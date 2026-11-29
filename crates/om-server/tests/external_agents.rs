#![cfg(target_os = "linux")]

use axum::http::{Method, header};
use om_core::auth::{IssuedToken, MemberRecord};
use om_core::team::{TeamAssistant, TeamOverview, TeamTask, TeamTaskStatus};
use om_server::harness::HarnessDescriptor;
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::process::Command;

const TOKEN: &str = "test-external-agent-owner";

struct Api {
    url: String,
    client: Client,
}

impl Api {
    async fn request<T: DeserializeOwned>(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> T {
        let mut request = self
            .client
            .request(method, format!("{}/api/v1{path}", self.url))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        assert!(
            status.is_success(),
            "{path} returned {status}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn post<T: DeserializeOwned>(&self, token: &str, path: &str, body: Value) -> T {
        self.request(token, Method::POST, path, Some(body)).await
    }

    async fn get<T: DeserializeOwned>(&self, token: &str, path: &str) -> T {
        self.request(token, Method::GET, path, None).await
    }
}

#[tokio::test]
async fn two_external_acp_programs_are_discoverable_and_runnable_by_a_member_in_mira_bot() {
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents.json");
    let command = env!("CARGO_BIN_EXE_om-fake-acp-agent");
    std::fs::write(
        &agents,
        json!({"agents":[
            {"id":"external-design","name":"External Design","program":command},
            {"id":"external-review","name":"External Review","program":command}
        ]})
        .to_string(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut server = Command::new(env!("CARGO_BIN_EXE_om-server"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", tmp.path())
        .env("OM_BIND", addr.to_string())
        .env("OM_DATA_DIR", tmp.path().join("data"))
        .env("OM_TOKEN", TOKEN)
        .env("OM_ALLOW_DIRECT_SANDBOX", "1")
        .env("OM_EXTERNAL_AGENTS_FILE", &agents)
        .current_dir(tmp.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let api = Api {
        url: format!("http://{addr}"),
        client: Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if api
                .client
                .get(format!("{}/healthz", api.url))
                .send()
                .await
                .is_ok_and(|res| res.status().is_success())
            {
                break;
            }
            assert!(
                server.try_wait().unwrap().is_none(),
                "om-server exited during agent registration"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let member: MemberRecord = api
        .post(
            TOKEN,
            "/members",
            json!({"display_name":"Guest Engineer","role":"member"}),
        )
        .await;
    let token: IssuedToken = api
        .post(
            TOKEN,
            &format!("/members/{}/tokens", member.id),
            json!({"label":"integration"}),
        )
        .await;
    let harnesses: Value = api.get(&token.secret, "/harnesses").await;
    let catalog: Vec<HarnessDescriptor> =
        serde_json::from_value(harnesses["harnesses"].clone()).unwrap();
    for (id, name) in [
        ("external-design", "External Design"),
        ("external-review", "External Review"),
    ] {
        let agent = catalog.iter().find(|agent| agent.id == id).unwrap();
        assert_eq!(agent.source.as_deref(), Some("external_acp"));
        assert_eq!(agent.display_name.as_deref(), Some(name));
    }
    assert!(!harnesses.to_string().contains(command));
    let mut profiles = Vec::new();
    for (harness, name, role) in [
        ("external-design", "Design", "Write a design"),
        ("external-review", "Review", "Check the result"),
    ] {
        let assistant: TeamAssistant = api
            .post(
                TOKEN,
                "/team/assistants",
                json!({
                    "name":name, "description":role, "instructions":"", "harness_id":harness
                }),
            )
            .await;
        profiles.push(assistant.id);
    }
    let overview: TeamOverview = api.get(&token.secret, "/team").await;
    let _: Value = api
        .post(
            &token.secret,
            &format!("/team/rooms/{}/messages", overview.rooms[0].id),
            json!({
                "text":"@Mira Bot：@Design Outline the design；@Review Assess the result"
            }),
        )
        .await;
    let tasks = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tasks: Vec<TeamTask> = api.get(&token.secret, "/team/tasks").await;
            if tasks.len() == 2 && tasks.iter().all(|task| task.status.finished()) {
                break tasks;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(tasks.iter().all(|task| {
        task.status == TeamTaskStatus::Completed
            && task.requester_id == member.id
            && task
                .result
                .as_deref()
                .is_some_and(|output| output.starts_with("echo: "))
    }));
    assert_ne!(tasks[0].session_id, tasks[1].session_id);
    assert!(
        profiles
            .iter()
            .all(|id| tasks.iter().any(|task| &task.assistant_id == id))
    );
    server.kill().await.unwrap();
}
