//! Exercise the installed CLI's ACP wire format against a local, restricted HTTP API.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;
use tokio::time::timeout;

const TOKEN: &str = concat!(
    "omag_",
    "0123456789abcdef0123456789abcdef",
    "0123456789abcdef0123456789abcdef"
);
const SESSION: &str = "guest-1";

#[derive(Default)]
struct History {
    requests: Vec<(Method, String, Value)>,
    status_reads: usize,
    turn: usize,
    cancelled: bool,
}

#[derive(Clone, Default)]
struct Host {
    history: Arc<Mutex<History>>,
    submit_started: Arc<Notify>,
    release_submit: Arc<Notify>,
}

fn event(seq: u64, payload: Value) -> Value {
    json!({"session_id":SESSION,"seq":seq,"ts":1,"payload":payload})
}

fn chunk(seq: u64, turn: &str, text: &str) -> Value {
    event(
        seq,
        json!({"type":"agent_message_chunk","turn_id":turn,"content":{"type":"text","text":text}}),
    )
}

fn ended(seq: u64, turn: &str, reason: &str) -> Value {
    event(
        seq,
        json!({"type":"turn_ended","turn_id":turn,"stop_reason":reason}),
    )
}

fn page(events: Vec<Value>, next: u64, has_more: bool) -> Value {
    json!({"events":events,"next_seq":next,"has_more":has_more})
}

async fn serve(
    State(host): State<Host>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.get("authorization").and_then(|v| v.to_str().ok())
        != Some(format!("Bearer {TOKEN}").as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    host.history
        .lock()
        .unwrap()
        .requests
        .push((method.clone(), uri.to_string(), body.clone()));
    if uri.path() == "/redirect/api/v1/agent-share" {
        return Redirect::temporary("/never-contact").into_response();
    }
    let path = uri
        .path()
        .strip_prefix("/gateway/api/v1/agent-share")
        .unwrap_or("unknown");
    if path == "/sessions/guest-1/prompts" && body["text"] == "hold-submit" {
        host.submit_started.notify_one();
        host.release_submit.notified().await;
    }
    let mut history = host.history.lock().unwrap();
    let result = match (method, path) {
        (Method::GET, "") => json!({"name":"Shared Test Assistant","assistant_id":"a-1"}),
        (Method::POST, "/sessions") if body == json!({}) => {
            json!({"id":SESSION,"status":"starting"})
        }
        (Method::GET, "/sessions/guest-1") => {
            history.status_reads += 1;
            let status = if history.status_reads == 1 {
                "starting"
            } else {
                "idle"
            };
            json!({"id":SESSION,"status":status})
        }
        (Method::POST, "/sessions/guest-1/prompts") => {
            history.turn += 1;
            json!({"turn_id":format!("t{}",history.turn)})
        }
        (Method::POST, "/sessions/guest-1/cancel") => {
            history.cancelled = true;
            return StatusCode::NO_CONTENT.into_response();
        }
        (Method::GET, "/sessions/guest-1/events") => {
            let cursor = uri
                .query()
                .unwrap_or_default()
                .split('&')
                .find_map(|q| q.strip_prefix("after_seq="))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap();
            match (history.turn, cursor) {
                (1, 0) => page(vec![], 3, true),
                (1, 3) => page(vec![chunk(5, "t1", "first ")], 8, true),
                (1, 8) => page(
                    vec![
                        chunk(9, "other", "wrong turn"),
                        chunk(10, "t1", "reply"),
                        ended(11, "t1", "max_tokens"),
                    ],
                    11,
                    false,
                ),
                (2, 11) => page(
                    vec![event(
                        12,
                        json!({"type":"status_changed","from":"running","to":"waiting_approval"}),
                    )],
                    12,
                    false,
                ),
                (2, 12) if history.cancelled => page(vec![ended(14, "t2", "cancelled")], 14, false),
                (2, 0) if history.cancelled => page(vec![ended(1, "t2", "cancelled")], 1, false),
                (3, 14) => page(vec![ended(15, "t3", "failed")], 15, false),
                _ => page(vec![], cursor, false),
            }
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(result).into_response()
}

impl Host {
    async fn start(&self) -> String {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let router = Router::new().fallback(serve).with_state(self.clone());
        tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap();
        });
        url
    }
}

struct Editor {
    child: Child,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Editor {
    fn start(url: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_om-cli"))
            .args(["acp", "--server", url])
            .env("OM_AGENT_SHARE_TOKEN", TOKEN)
            .env("OM_TOKEN", "unused-member-token")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            lines,
        }
    }

    async fn write(&mut self, value: Value) {
        self.input
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
        self.input.flush().await.unwrap();
    }

    async fn call(&mut self, id: Value, method: &str, params: Value) {
        self.write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
    }

    async fn next(&mut self) -> Value {
        let line = timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("unexpected EOF");
        let value: Value =
            serde_json::from_str(&line).expect("stdout contains only JSON-RPC messages");
        assert_eq!(value["jsonrpc"], "2.0");
        value
    }

    async fn initialize(&mut self) -> Value {
        self.call(
            json!(0),
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        )
        .await;
        self.next().await
    }

    async fn finish(self) {
        drop(self.input);
        let output = timeout(Duration::from_secs(5), self.child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
    }
}

#[tokio::test]
async fn real_stdio_streams_pages_tracks_turns_and_cancels_during_approval() {
    let host = Host::default();
    let url = host.start().await;
    let mut editor = Editor::start(&format!("{url}/gateway/api/v1/"));
    editor.call(json!(-1), "session/new", json!({})).await;
    assert_eq!(editor.next().await["error"]["code"], -32600);
    let init = editor.initialize().await;
    assert_eq!(init["result"]["protocolVersion"], 1);
    assert_eq!(
        init["result"]["agentInfo"]["title"],
        "Shared Test Assistant"
    );
    assert_eq!(init["result"]["agentCapabilities"], json!({}));

    let cwd = "/private/editor/workspace";
    editor.call(json!(1),"session/new",json!({"cwd":cwd,"mcpServers":[{"name":"private","command":"/private/tool","args":[],"env":[{"name":"KEY","value":"do-not-send"}]}]})).await;
    assert_eq!(editor.next().await["error"]["code"], -32602);
    editor
        .call(
            json!(2),
            "session/new",
            json!({"cwd":cwd,"mcpServers":[],"_meta":{"private":"do-not-send"}}),
        )
        .await;
    assert_eq!(editor.next().await["result"]["sessionId"], SESSION);
    editor
        .call(
            json!(3),
            "session/prompt",
            json!({"sessionId":"other","prompt":[{"type":"text","text":"must stay local"}]}),
        )
        .await;
    assert_eq!(editor.next().await["error"]["code"], -32002);
    editor
        .call(json!(4), "session/load", json!({"sessionId":SESSION}))
        .await;
    assert_eq!(editor.next().await["error"]["code"], -32601);
    editor
        .call(
            json!(5),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"image","data":"do-not-send"}]}),
        )
        .await;
    assert_eq!(editor.next().await["error"]["code"], -32602);

    editor.call(json!("one"),"session/prompt",json!({"sessionId":SESSION,"prompt":[
        {"type":"text","text":"Hello"},{"type":"resource_link","name":"Guide","uri":"https://example.test/guide"}
    ]})).await;
    let mut chunks = Vec::new();
    loop {
        let message = editor.next().await;
        if message["id"] == "one" {
            assert_eq!(message["result"]["stopReason"], "max_tokens");
            break;
        }
        assert_eq!(message["method"], "session/update");
        assert_eq!(message["params"]["sessionId"], SESSION);
        let update = &message["params"]["update"];
        assert_eq!(update["sessionUpdate"], "agent_message_chunk");
        chunks.push(update["content"]["text"].as_str().unwrap().to_owned());
    }
    assert_eq!(chunks.len(), 3);
    assert!(chunks[0].contains("starting"));
    assert_eq!(&chunks[1..], &["first ", "reply"]);

    editor
        .call(
            json!("two"),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"text","text":"next"}]}),
        )
        .await;
    let waiting = editor.next().await;
    assert_eq!(waiting["method"], "session/update");
    assert!(
        waiting["params"]["update"]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("approval in the space")
    );
    editor
        .call(
            json!(6),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"text","text":"duplicate"}]}),
        )
        .await;
    assert_eq!(editor.next().await["error"]["code"], -32602);
    editor
        .write(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}}))
        .await;
    let stopped = editor.next().await;
    assert_eq!(stopped["id"], "two");
    assert_eq!(stopped["result"]["stopReason"], "cancelled");
    editor
        .call(
            json!(7),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"text","text":"fail"}]}),
        )
        .await;
    let failed = editor.next().await;
    assert_eq!(failed["id"], 7);
    assert_eq!(failed["error"]["code"], -32603);
    editor.finish().await;

    let history = host.history.lock().unwrap();
    assert_eq!(history.turn, 3);
    let prompt = history
        .requests
        .iter()
        .find(|(_, p, _)| p.ends_with("/prompts"))
        .unwrap();
    assert_eq!(
        prompt.2,
        json!({"text":"Hello\nGuide (https://example.test/guide)"})
    );
    assert_eq!(
        history
            .requests
            .iter()
            .filter(|(m, p, _)| m == Method::POST && p.ends_with("/sessions"))
            .count(),
        1
    );
    assert_eq!(
        history
            .requests
            .iter()
            .filter(|(_, p, _)| p.contains("after_seq=0&"))
            .count(),
        1
    );
    assert_eq!(
        history
            .requests
            .iter()
            .filter(|(_, p, _)| p.ends_with("/cancel"))
            .count(),
        1
    );
    let wire = format!("{:?}", history.requests);
    for private in [cwd, "do-not-send", "unused-member-token", "duplicate"] {
        assert!(!wire.contains(private), "private input reached the host");
    }
}

#[tokio::test]
async fn cancellation_during_prompt_submission_reaches_the_accepted_turn() {
    let host = Host::default();
    host.history.lock().unwrap().turn = 1;
    let url = host.start().await;
    let mut editor = Editor::start(&format!("{url}/gateway"));
    assert_eq!(editor.initialize().await["result"]["protocolVersion"], 1);
    editor
        .call(
            json!(1),
            "session/new",
            json!({"cwd":"C:\\editor","mcpServers":[]}),
        )
        .await;
    assert_eq!(editor.next().await["result"]["sessionId"], SESSION);
    editor
        .call(
            json!(2),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"text","text":"hold-submit"}]}),
        )
        .await;
    assert_eq!(editor.next().await["method"], "session/update");
    timeout(Duration::from_secs(5), host.submit_started.notified())
        .await
        .unwrap();
    editor
        .write(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}}))
        .await;
    editor
        .call(
            json!(3),
            "session/prompt",
            json!({"sessionId":SESSION,"prompt":[{"type":"text","text":"duplicate"}]}),
        )
        .await;
    assert_eq!(editor.next().await["error"]["code"], -32602);
    assert!(!host.history.lock().unwrap().cancelled);
    host.release_submit.notify_one();
    let reply = editor.next().await;
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["result"]["stopReason"], "cancelled");
    editor.finish().await;
    assert!(host.history.lock().unwrap().cancelled);
}

#[tokio::test]
async fn same_origin_redirect_is_not_followed_with_the_bearer() {
    let host = Host::default();
    let url = host.start().await;
    let mut editor = Editor::start(&format!("{url}/redirect"));
    let init = editor.initialize().await;
    assert_eq!(init["error"]["code"], -32603);
    assert!(
        init["error"]["message"]
            .as_str()
            .unwrap()
            .contains("redirect")
    );
    editor.finish().await;
    assert_eq!(host.history.lock().unwrap().requests.len(), 1);
}
