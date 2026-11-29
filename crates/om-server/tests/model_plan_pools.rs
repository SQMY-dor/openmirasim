#![cfg(target_os = "linux")]

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use om_core::api::ListEventsResponse;
use om_core::auth::{IssuedToken, MemberRecord};
use om_core::content::{ContentBlock, Prompt};
use om_core::credits::{CreditCall, CreditCallState, CreditPool};
use om_core::event::EventPayload;
use om_core::session::{SessionStatus, SessionSummary};
use om_core::usage_dashboard::{PlanAvailability, UsageDashboard};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::process::Command;

const OWNER: &str = "test-server-owner";
const MODEL: &str = "plan-pool-model";
const KEY_A: &str = "test-provider-plan-a";
const KEY_B: &str = "test-provider-plan-b";

// This runs through the real Codex adapter and the environment of a child process.
// The stub replaces only the vendor CLI and uses the same model URL every turn.
const TEST_AGENT: &str = r#"#!/usr/bin/python3
import json
import os
import sys
from urllib import request
from urllib.error import HTTPError

model = sys.argv[sys.argv.index("--model") + 1]
prompt = sys.argv[sys.argv.index("--") + 1]
base = os.environ["OPENAI_BASE_URL"]
token = os.environ["OPENAI_API_KEY"]
assert base.endswith("/p/openai")
assert token.startswith("ost_")
payload = json.dumps({"model": model, "input": prompt, "stream": True}).encode()
opener = request.build_opener(request.ProxyHandler({}))
try:
    with opener.open(request.Request(base + "/responses", data=payload, headers={
        "Authorization": "Bearer " + token, "Content-Type": "application/json",
        "OpenAI-Project": "client-requested-project",
    }), timeout=5) as response:
        expected = b"response.failed" if prompt == "stream-started" else b"response.completed"
        assert expected in response.read()
except HTTPError as error:
    body = json.load(error)["error"]
    expected = {"ordinary-rate-limit": "rate_limit_exceeded", "platform-quota": "credit_balance_exhausted"}.get(prompt, "om_proxy_error")
    assert error.code == 429 and body.get("code", body.get("type")) == expected
    retry = int(error.headers["Retry-After"])
    if prompt == "ordinary-rate-limit":
        assert retry == 12
    elif prompt == "platform-quota":
        assert retry == 90
    else:
        assert 20 <= retry <= 30
print(json.dumps({"type":"thread.started","thread_id":"test-plan-pool"}))
print(json.dumps({"type":"item.completed","item":{"id":"result","type":"agent_message","text":"expected response"}}))
"#;

type Observed = Arc<Mutex<Vec<(char, String)>>>;

async fn model_endpoint(
    State(observed): State<Observed>,
    headers: HeaderMap,
    axum::Json(request): axum::Json<Value>,
) -> Response {
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    assert!(!headers.contains_key("openai-project"));
    let key = headers[header::AUTHORIZATION].to_str().unwrap();
    let plan = if key == format!("Bearer {KEY_A}") {
        'A'
    } else {
        assert_eq!(key, format!("Bearer {KEY_B}"));
        'B'
    };
    let input = request["input"].as_str().unwrap();
    observed.lock().unwrap().push((plan, input.to_owned()));

    let (code, hint, scope) = match (plan, input) {
        ('A', "ordinary-rate-limit") => ("rate_limit_exceeded", ("retry-after", "12"), None),
        ('A', "platform-quota") => (
            "credit_balance_exhausted",
            ("retry-after", "90"),
            Some("quota; scope=platform"),
        ),
        ('A', "switch") => (
            "credit_balance_exhausted",
            ("retry-after", "60"),
            Some("quota; scope=account"),
        ),
        ('B', "all-exhausted") => (
            "credit_balance_exhausted",
            ("retry-after-ms", "30000"),
            None,
        ),
        ('A', "stream-started") => {
            return (
                [(header::CONTENT_TYPE, "text/event-stream")],
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"started\"}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"credit_balance_exhausted\"}}}\n\n",
            ).into_response();
        }
        ('A', "first") | ('B', "switch" | "other-member") => {
            return (
                [(header::CONTENT_TYPE, "text/event-stream")],
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n",
            ).into_response();
        }
        _ => panic!("unexpected upstream request on plan {plan} for {input}"),
    };
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        [hint],
        axum::Json(json!({"error":{"code":code}})),
    )
        .into_response();
    if let Some(scope) = scope {
        response
            .headers_mut()
            .insert("x-router-failure", scope.parse().unwrap());
    }
    response
}

struct Api {
    base: String,
    client: reqwest::Client,
}

impl Api {
    async fn send<T: DeserializeOwned>(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> T {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let body = response.bytes().await.unwrap();
        assert!(
            status.is_success(),
            "{path} returned {status}: {}",
            String::from_utf8_lossy(&body)
        );
        serde_json::from_slice(&body).unwrap()
    }

    async fn get<T: DeserializeOwned>(&self, token: &str, path: &str) -> T {
        self.send(token, Method::GET, path, None).await
    }

    async fn post<T: DeserializeOwned>(&self, token: &str, path: &str, body: Value) -> T {
        self.send(token, Method::POST, path, Some(body)).await
    }

    async fn wait_idle(&self, session_path: &str) {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if self.get::<SessionSummary>(OWNER, session_path).await.status
                    == SessionStatus::Idle
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}

fn write_config(dir: &Path, upstream: &str) {
    std::fs::write(dir.join("fake-agent"), TEST_AGENT).unwrap();
    std::fs::set_permissions(
        dir.join("fake-agent"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(dir.join("plans.json"), json!({
        "openai": {
            "kind":"open_ai", "upstream":format!("{upstream}/v1"),
            "retry_after_seconds":600,
            "quota_errors":[{"status":429,"matches":[{"pointer":"/error/code","equals":"credit_balance_exhausted"}]}],
            "plans":[{"id":"primary","key_env":"TEST_PLAN_A_KEY"},{"id":"next","key_env":"TEST_PLAN_B_KEY"}],
        }
    }).to_string()).unwrap();
    std::fs::write(
        dir.join("rates.json"),
        json!({
            "openai": { MODEL: {"input_per_token":2,"output_per_token":3,"reserve":40} }
        })
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn two_members_share_one_model_entry_and_switch_only_after_plan_exhaustion() {
    let observed = Observed::default();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = format!("http://{}", upstream.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/responses", post(model_endpoint))
        .with_state(observed.clone());
    let upstream_task = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    write_config(folder, &upstream_addr);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut server = Command::new(env!("CARGO_BIN_EXE_om-server"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", folder)
        .env("OM_BIND", addr.to_string())
        .env("OM_DATA_DIR", folder.join("data"))
        .env("OM_TOKEN", OWNER)
        .env("OM_ALLOW_DIRECT_SANDBOX", "1")
        .env("OM_MODEL_PLAN_POOLS_FILE", folder.join("plans.json"))
        .env("OM_MODEL_CREDIT_RATES_FILE", folder.join("rates.json"))
        .env("OM_CODEX_BIN", folder.join("fake-agent"))
        .env("OPENAI_API_KEY", "test-legacy-key")
        .env("OPENAI_BASE_URL", "http://127.0.0.1:1/v1")
        .env("TEST_PLAN_A_KEY", KEY_A)
        .env("TEST_PLAN_B_KEY", KEY_B)
        .current_dir(folder)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let api = Api {
        base: format!("http://{addr}"),
        client: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap(),
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if api
                .client
                .get(format!("{}/healthz", api.base))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            assert!(
                server.try_wait().unwrap().is_none(),
                "om-server exited during startup"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let mut tokens = Vec::new();
    for name in ["Alice", "Bob"] {
        let member: MemberRecord = api
            .post(
                OWNER,
                "/api/v1/members",
                json!({"display_name":name,"role":"member"}),
            )
            .await;
        let path = format!("/api/v1/members/{}/tokens", member.id);
        let token: IssuedToken = api.post(OWNER, &path, json!({"label":"test"})).await;
        tokens.push((member.id, token.secret));
    }
    let _: Value = api
        .post(
            OWNER,
            "/api/v1/model-credits/batches",
            json!({"reference":"local","units":500}),
        )
        .await;
    let mut session_paths = Vec::new();
    for (_, token) in &tokens {
        let session: SessionSummary = api
            .post(
                token,
                "/api/v1/sessions",
                json!({"config":{
                    "harness_id":"codexcli","cwd":folder,"model":MODEL,"sandbox":"direct"
                }}),
            )
            .await;
        session_paths.push(format!("/api/v1/sessions/{}", session.id));
    }
    let mut turn_ids = Vec::new();
    for (member, input) in [
        (0, "first"),
        (0, "ordinary-rate-limit"),
        (0, "platform-quota"),
        (0, "stream-started"),
        (0, "switch"),
        (1, "other-member"),
        (1, "all-exhausted"),
        (0, "next-request"),
    ] {
        let session_path = &session_paths[member];
        api.wait_idle(session_path).await;
        let prompts = format!("{session_path}/prompts");
        let reply: Value = api
            .post(
                &tokens[member].1,
                &prompts,
                json!({"prompt":Prompt::text(input)}),
            )
            .await;
        let turn = reply["turn_id"].as_str().unwrap();
        turn_ids.push((tokens[member].0.clone(), turn.to_owned()));
        api.wait_idle(session_path).await;
        if input == "switch" {
            let view: UsageDashboard = api.get(&tokens[member].1, "/api/v1/team/usage").await;
            let slots = &view
                .providers
                .iter()
                .find(|p| p.provider == "openai")
                .unwrap()
                .slots;
            assert_eq!(
                (slots[0].status, slots[1].status),
                (PlanAvailability::Cooldown, PlanAvailability::Preferred)
            );
            assert!(slots[0].retry_at.is_some_and(|at| at > view.as_of));
            let snapshot = serde_json::to_string(&view.providers).unwrap();
            for secret in [KEY_A, KEY_B, "TEST_PLAN", &upstream_addr] {
                assert!(!snapshot.contains(secret));
            }
        }
        let events: ListEventsResponse = api.get(OWNER, &format!("{session_path}/events")).await;
        assert!(
            events.events.iter().any(|event| matches!(
                &event.payload,
                EventPayload::AgentMessageChunk { turn_id, content: ContentBlock::Text { text } }
                    if turn_id.as_str() == turn && text == "expected response"
            )),
            "agent did not verify the reply for {input}"
        );
    }

    let seen = observed.lock().unwrap().clone();
    assert_eq!(
        seen,
        [
            ('A', "first"),
            ('A', "ordinary-rate-limit"),
            ('A', "platform-quota"),
            ('A', "stream-started"),
            ('A', "switch"),
            ('B', "switch"),
            ('B', "other-member"),
            ('B', "all-exhausted"),
        ]
        .map(|(plan, input)| (plan, input.to_owned()))
    );
    let calls: Vec<CreditCall> = api.get(OWNER, "/api/v1/model-credits/calls").await;
    assert_eq!(calls.len(), turn_ids.len());
    for ((member, turn), state) in turn_ids.iter().zip([
        CreditCallState::Measured,
        CreditCallState::Rejected,
        CreditCallState::Rejected,
        CreditCallState::Unverified,
        CreditCallState::Measured,
        CreditCallState::Measured,
        CreditCallState::Rejected,
        CreditCallState::Rejected,
    ]) {
        let call = calls
            .iter()
            .find(|row| row.turn_id.as_str() == turn)
            .unwrap();
        assert_eq!((&call.member_id, call.state), (member, state));
        let charged = match state {
            CreditCallState::Measured => 12,
            CreditCallState::Unverified => 40,
            _ => 0,
        };
        assert_eq!(call.charged, Some(charged));
    }
    let pool: CreditPool = api.get(OWNER, "/api/v1/model-credits").await;
    assert_eq!(pool.available, 424);
    let view: UsageDashboard = api.get(OWNER, "/api/v1/team/usage").await;
    assert_eq!(view.report.totals.charged, 76);
    assert_eq!(view.report.totals.rejected, 4);
    let slots = &view
        .providers
        .iter()
        .find(|p| p.provider == "openai")
        .unwrap()
        .slots;
    assert!(
        slots
            .iter()
            .all(|slot| slot.status == PlanAvailability::Cooldown && slot.retry_at.is_some())
    );
    server.kill().await.unwrap();
    upstream_task.abort();
}
