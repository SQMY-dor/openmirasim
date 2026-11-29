//! ACP v1 stdio agent backed exclusively by a share-scoped OpenMirasim HTTP API.

use clap::Args;
use futures::StreamExt;
use om_core::agent_shares::{
    AGENT_SHARE_PREFIX, MAX_AGENT_PROMPT_CHARS, SharedAgentEvents, SharedAgentInfo,
    SharedAgentPrompt, SharedAgentSession, SharedAgentTurn,
};
use om_core::content::ContentBlock;
use om_core::event::EventPayload;
use om_core::session::{SessionStatus, StopReason};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tokio_util::codec::{FramedRead, LinesCodec, LinesCodecError};

const MAX_FRAME: usize = 512 * 1024;
const MAX_HTTP_BODY: usize = 4 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Args)]
pub struct AcpArgs {
    /// OpenMirasim server or reverse-proxy base URL. Use HTTPS outside loopback.
    #[arg(long, env = "OM_SERVER_URL", default_value = "http://127.0.0.1:4939")]
    server: String,
}

#[derive(Debug)]
struct RpcError {
    code: i32,
    message: String,
    transient: bool,
}

type RpcResult<T> = Result<T, RpcError>;

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            transient: false,
        }
    }

    fn params(message: &'static str) -> Self {
        Self::new(-32602, message)
    }

    fn internal(message: &'static str) -> Self {
        Self::new(-32603, message)
    }

    fn transport(_: reqwest::Error) -> Self {
        Self {
            transient: true,
            ..Self::internal(
                "Lost contact with the OpenMirasim server. Check the server before resending a prompt.",
            )
        }
    }

    fn http(status: StatusCode) -> Self {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Self::new(
                -32000,
                "Access denied. Check OM_AGENT_SHARE_TOKEN and whether the space still shares this assistant.",
            ),
            StatusCode::NOT_FOUND | StatusCode::GONE => Self::new(
                -32002,
                "The shared assistant or session is no longer available.",
            ),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                Self::params("The space rejected the request parameters.")
            }
            StatusCode::CONFLICT => {
                Self::params("The shared session cannot accept this action in its current state.")
            }
            StatusCode::PAYMENT_REQUIRED | StatusCode::TOO_MANY_REQUESTS => Self::internal(
                "The space has reached a usage limit. Contact the person sharing this assistant.",
            ),
            status if status.is_redirection() => Self::internal(
                "The server returned a redirect. Set --server to the final OpenMirasim URL.",
            ),
            status => Self {
                transient: status.is_server_error(),
                ..Self::new(
                    -32603,
                    format!("The OpenMirasim server returned HTTP {}.", status.as_u16()),
                )
            },
        }
    }
}

/// The bearer is attached only to URLs constructed under the guest route.
#[derive(Clone)]
struct GuestApi {
    base: Url,
    auth: HeaderValue,
    client: Client,
}

impl GuestApi {
    fn new(server: &str, token: &str) -> Result<Self, &'static str> {
        let mut base = Url::parse(server).map_err(|_| "invalid --server URL")?;
        let host = base.host_str().ok_or("the server URL needs a hostname")?;
        let local = host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !(base.scheme() == "https" || (base.scheme() == "http" && local)) {
            return Err("use an HTTPS server URL, or HTTP on loopback");
        }
        if !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("provide the server URL without credentials, query, or fragment");
        }
        let is_api_base = base.path().trim_end_matches('/').ends_with("/api/v1");
        {
            let mut path = base
                .path_segments_mut()
                .map_err(|_| "invalid server base URL")?;
            path.pop_if_empty();
            if !is_api_base {
                path.extend(["api", "v1"]);
            }
            path.push("agent-share");
        }
        let valid_token = token
            .strip_prefix(AGENT_SHARE_PREFIX)
            .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()));
        if !valid_token {
            return Err(
                "set OM_AGENT_SHARE_TOKEN to the assistant share token issued by the space",
            );
        }
        let mut auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "invalid OM_AGENT_SHARE_TOKEN")?;
        auth.set_sensitive(true);
        let mut builder = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if local {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| "cannot initialize the HTTP client")?;
        Ok(Self { base, auth, client })
    }

    fn request(&self, method: Method, suffix: &[&str]) -> RequestBuilder {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated HTTP base")
            .extend(suffix.iter().copied());
        self.client
            .request(method, url)
            .header(AUTHORIZATION, self.auth.clone())
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> RpcResult<T> {
        let mut response = request.send().await.map_err(RpcError::transport)?;
        if !response.status().is_success() {
            return Err(RpcError::http(response.status()));
        }
        let mut body = Vec::new();
        while let Some(part) = response.chunk().await.map_err(RpcError::transport)? {
            if part.len() > MAX_HTTP_BODY - body.len() {
                return Err(RpcError::internal(
                    "The server response exceeded the bridge size limit.",
                ));
            }
            body.extend_from_slice(&part);
        }
        serde_json::from_slice(&body).map_err(|_| {
            RpcError::internal("The server returned an invalid assistant share response.")
        })
    }

    async fn create_session(&self) -> RpcResult<String> {
        let request = self
            .request(Method::POST, &["sessions"])
            .header(CONTENT_TYPE, "application/json")
            .body("{}");
        let session: SharedAgentSession = self.json(request).await?;
        if !valid_session_id(session.id.as_str()) {
            return Err(RpcError::internal(
                "The space returned an invalid session identifier.",
            ));
        }
        Ok(session.id.0)
    }

    async fn status(&self, id: &str) -> RpcResult<SessionStatus> {
        let session: SharedAgentSession = self
            .json(self.request(Method::GET, &["sessions", id]))
            .await?;
        if session.id.as_str() != id {
            return Err(RpcError::internal(
                "The space returned a different session.",
            ));
        }
        Ok(session.status)
    }

    async fn events(&self, id: &str, cursor: u64) -> RpcResult<SharedAgentEvents> {
        let request = self
            .request(Method::GET, &["sessions", id, "events"])
            .query(&[("after_seq", cursor), ("limit", 16)]);
        self.json(request).await
    }

    async fn cancel(&self, id: &str) -> RpcResult<()> {
        let status = self
            .request(Method::POST, &["sessions", id, "cancel"])
            .send()
            .await
            .map_err(RpcError::transport)?
            .status();
        // A turn may already have ended while the cancellation crossed the network.
        if status.is_success() || status == StatusCode::CONFLICT {
            Ok(())
        } else {
            Err(RpcError::http(status))
        }
    }
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Default)]
struct Session {
    cursor: u64,
    cancel: Option<watch::Sender<bool>>,
}

enum Completed {
    New {
        id: Value,
        session: RpcResult<String>,
    },
    Prompt {
        id: Value,
        session: String,
        cursor: u64,
        result: RpcResult<Value>,
    },
}

struct Bridge {
    api: GuestApi,
    initialized: bool,
    sessions: HashMap<String, Session>,
    tasks: JoinSet<Completed>,
    out: mpsc::Sender<Value>,
}

fn reply(id: Value, result: RpcResult<Value>) -> Value {
    match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err(err) => {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":err.code,"message":err.message}})
        }
    }
}

impl Bridge {
    async fn send(&self, frame: Value) -> io::Result<()> {
        self.out
            .send(frame)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP output closed"))
    }

    async fn receive(&mut self, message: Value) -> io::Result<()> {
        let id = message.get("id").cloned();
        let valid_id = id
            .as_ref()
            .is_none_or(|id| id.is_string() || id.is_i64() || id.is_u64());
        if message["jsonrpc"] != "2.0" || !valid_id {
            return self
                .send(reply(
                    Value::Null,
                    Err(RpcError::new(-32600, "Invalid JSON-RPC request.")),
                ))
                .await;
        }
        let Some(method) = message["method"].as_str() else {
            if id.is_some() && (message.get("result").is_some() || message.get("error").is_some()) {
                return Ok(());
            }
            return self
                .send(reply(
                    id.unwrap_or(Value::Null),
                    Err(RpcError::new(-32600, "Missing request method.")),
                ))
                .await;
        };
        let params = &message["params"];
        let Some(id) = id else {
            if method == "session/cancel"
                && let Some(session) = params["sessionId"]
                    .as_str()
                    .and_then(|s| self.sessions.get(s))
                && let Some(cancel) = &session.cancel
            {
                cancel.send_replace(true);
            }
            return Ok(());
        };
        let result = match self.request(method, params, &id).await {
            Ok(None) => return Ok(()),
            Ok(Some(value)) => Ok(value),
            Err(error) => Err(error),
        };
        self.send(reply(id, result)).await
    }

    async fn request(
        &mut self,
        method: &str,
        params: &Value,
        id: &Value,
    ) -> RpcResult<Option<Value>> {
        match method {
            "initialize" => {
                if self.initialized {
                    return Err(RpcError::new(
                        -32600,
                        "This connection is already initialized.",
                    ));
                }
                if params["protocolVersion"].as_u64().unwrap_or(0) == 0 {
                    return Err(RpcError::params("An integer protocolVersion is required."));
                }
                let info: SharedAgentInfo =
                    self.api.json(self.api.request(Method::GET, &[])).await?;
                self.initialized = true;
                Ok(Some(
                    json!({"protocolVersion":1,"agentCapabilities":{},"authMethods":[],
                    "agentInfo":{"name":"openmirasim-share","title":info.name,"version":env!("CARGO_PKG_VERSION")}}),
                ))
            }
            _ if !self.initialized => Err(RpcError::new(
                -32600,
                "Initialize the ACP connection first.",
            )),
            "session/new" => {
                validate_setup(params)?;
                let api = self.api.clone();
                let id = id.clone();
                self.tasks.spawn(async move {
                    Completed::New {
                        id,
                        session: api.create_session().await,
                    }
                });
                Ok(None)
            }
            "session/prompt" => {
                let name = params["sessionId"]
                    .as_str()
                    .ok_or_else(|| RpcError::params("A sessionId is required."))?;
                let session = self.sessions.get_mut(name).ok_or_else(|| {
                    RpcError::new(-32002, "Unknown session on this ACP connection.")
                })?;
                if session.cancel.is_some() {
                    return Err(RpcError::params(
                        "A prompt is already running in this session.",
                    ));
                }
                let text = prompt_text(&params["prompt"])?;
                let (tx, rx) = watch::channel(false);
                session.cancel = Some(tx);
                let mut cursor = session.cursor;
                let (api, out, id, session) = (
                    self.api.clone(),
                    self.out.clone(),
                    id.clone(),
                    name.to_owned(),
                );
                self.tasks.spawn(async move {
                    let result = run_turn(&api, &out, &session, &mut cursor, text, rx).await;
                    Completed::Prompt {
                        id,
                        session,
                        cursor,
                        result,
                    }
                });
                Ok(None)
            }
            "session/cancel" => Err(RpcError::new(
                -32600,
                "Send session/cancel as a notification without an id.",
            )),
            _ => Err(RpcError::new(-32601, "Unsupported ACP method.")),
        }
    }

    async fn complete(&mut self, finished: Completed) -> io::Result<()> {
        let frame = match finished {
            Completed::New { id, session } => reply(
                id,
                session.and_then(|name| {
                    if self.sessions.contains_key(&name) {
                        return Err(RpcError::internal(
                            "The server reused an active session identifier.",
                        ));
                    }
                    self.sessions.insert(name.clone(), Session::default());
                    Ok(json!({"sessionId":name}))
                }),
            ),
            Completed::Prompt {
                id,
                session,
                cursor,
                result,
            } => {
                if let Some(session) = self.sessions.get_mut(&session) {
                    session.cancel = None;
                    session.cursor = cursor;
                }
                reply(id, result)
            }
        };
        self.send(frame).await
    }

    async fn serve(mut self) -> io::Result<()> {
        let mut frames = FramedRead::new(
            tokio::io::stdin(),
            LinesCodec::new_with_max_length(MAX_FRAME),
        );
        loop {
            tokio::select! {
                Some(task) = self.tasks.join_next() => self.complete(task.map_err(io::Error::other)?).await?,
                frame = frames.next() => {
                    let message = match frame {
                        Some(Ok(line)) => serde_json::from_str(&line).map_err(|_| RpcError::new(-32700,"Invalid JSON.")),
                        Some(Err(LinesCodecError::MaxLineLengthExceeded)) => Err(RpcError::new(-32600,"ACP message exceeds the size limit.")),
                        Some(Err(LinesCodecError::Io(err))) if err.kind() == io::ErrorKind::InvalidData => Err(RpcError::new(-32700,"ACP messages require UTF-8.")),
                        Some(Err(LinesCodecError::Io(err))) => return Err(err),
                        None => break,
                    };
                    match message {
                        Ok(value) => self.receive(value).await?,
                        Err(error) => self.send(reply(Value::Null,Err(error))).await?,
                    }
                }
            }
        }
        // Editors close stdin when the connection ends. Stop accepted remote work too.
        for session in self.sessions.values() {
            if let Some(cancel) = &session.cancel {
                cancel.send_replace(true);
            }
        }
        if let Ok(result) = timeout(HTTP_TIMEOUT + CANCEL_TIMEOUT, async {
            while let Some(task) = self.tasks.join_next().await {
                self.complete(task.map_err(io::Error::other)?).await?;
            }
            io::Result::Ok(())
        })
        .await
        {
            result?;
        }
        Ok(())
    }
}

fn validate_setup(params: &Value) -> RpcResult<()> {
    let cwd = params["cwd"].as_str().unwrap_or_default();
    let absolute_drive = cwd.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && matches!(cwd.as_bytes().get(1..3), Some(b":/" | b":\\"));
    if !(cwd.starts_with('/') || cwd.starts_with("\\\\") || absolute_drive) {
        return Err(RpcError::params(
            "session/new requires an absolute client cwd.",
        ));
    }
    if !params["mcpServers"].as_array().is_some_and(Vec::is_empty) {
        return Err(RpcError::params(
            "Use an empty mcpServers list. The shared assistant uses tools and a workspace chosen by the space.",
        ));
    }
    if !params["systemPrompt"].is_null()
        || params["additionalDirectories"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    {
        return Err(RpcError::params(
            "The space owns this assistant's instructions and workspace.",
        ));
    }
    Ok(())
}

fn prompt_text(blocks: &Value) -> RpcResult<String> {
    let blocks = blocks
        .as_array()
        .ok_or_else(|| RpcError::params("prompt must be an array of content blocks."))?;
    let mut parts = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => parts.push(
                block["text"]
                    .as_str()
                    .ok_or_else(|| RpcError::params("Missing prompt text."))?
                    .to_owned(),
            ),
            Some("resource_link") => {
                let (Some(name), Some(uri)) = (block["name"].as_str(), block["uri"].as_str())
                else {
                    return Err(RpcError::params("A resource link requires a name and URI."));
                };
                // Forward only the explicit reference; never open a local file or URL.
                parts.push(format!("{name} ({uri})"));
            }
            _ => {
                return Err(RpcError::params(
                    "The shared assistant accepts text and resource links.",
                ));
            }
        }
    }
    let text = parts.join("\n");
    if text.trim().is_empty() || text.chars().count() > MAX_AGENT_PROMPT_CHARS {
        return Err(RpcError::params(
            "Send a nonempty prompt of up to 16000 characters.",
        ));
    }
    Ok(text)
}

async fn message_chunk(out: &mpsc::Sender<Value>, session: &str, mut text: &str) -> RpcResult<()> {
    while !text.is_empty() {
        let mut end = text.len().min(16 * 1024);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let (part, rest) = text.split_at(end);
        out.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":part}}}}))
            .await.map_err(|_| RpcError::internal("The ACP client disconnected."))?;
        text = rest;
    }
    Ok(())
}

async fn run_turn(
    api: &GuestApi,
    out: &mpsc::Sender<Value>,
    session: &str,
    cursor: &mut u64,
    text: String,
    mut cancel: watch::Receiver<bool>,
) -> RpcResult<Value> {
    let ready = async {
        let mut announced = false;
        loop {
            match api.status(session).await? {
                SessionStatus::Idle => return Ok(()),
                SessionStatus::Starting => {
                    if !announced {
                        message_chunk(
                            out,
                            session,
                            "[OpenMirasim] The shared assistant is starting.\n",
                        )
                        .await?;
                        announced = true;
                    }
                    sleep(POLL_INTERVAL).await;
                }
                _ => {
                    return Err(RpcError::params(
                        "The shared session is unavailable for a new prompt.",
                    ));
                }
            }
        }
    };
    tokio::select! {
        biased;
        _ = cancel.wait_for(|value| *value) => return Ok(json!({"stopReason":"cancelled"})),
        result = timeout(Duration::from_secs(120), ready) => result.map_err(|_| RpcError::internal("The shared assistant did not finish starting."))??,
    }
    // Once submitted, wait for the turn id even if a cancel arrives in flight.
    let request = api
        .request(Method::POST, &["sessions", session, "prompts"])
        .header(CONTENT_TYPE, "application/json")
        .body(
            serde_json::to_vec(&SharedAgentPrompt { text })
                .map_err(|_| RpcError::internal("Could not encode the prompt."))?,
        );
    let started: SharedAgentTurn = api.json(request).await?;
    let stream = stream_turn(api, out, session, started.turn_id.as_str(), cursor);
    tokio::pin!(stream);
    tokio::select! {
        result = &mut stream => return result,
        _ = cancel.wait_for(|value| *value) => {}
    }
    api.cancel(session).await?;
    timeout(CANCEL_TIMEOUT, stream).await.map_err(|_| RpcError::internal("The space has not confirmed cancellation. Check the session before sending another prompt."))?
}

async fn stream_turn(
    api: &GuestApi,
    out: &mpsc::Sender<Value>,
    session: &str,
    turn: &str,
    cursor: &mut u64,
) -> RpcResult<Value> {
    let mut retries = 0;
    loop {
        let page = match api.events(session, *cursor).await {
            Err(err) if err.transient && retries < 3 => {
                retries += 1;
                sleep(POLL_INTERVAL * retries).await;
                continue;
            }
            result => result?,
        };
        retries = 0;
        if page.next_seq < *cursor || (page.has_more && page.next_seq == *cursor) {
            return Err(RpcError::internal(
                "The server returned an invalid event cursor.",
            ));
        }
        for event in page.events {
            if event.session_id.as_str() != session
                || event.seq <= *cursor
                || event.seq > page.next_seq
            {
                return Err(RpcError::internal(
                    "The server returned an invalid session event sequence.",
                ));
            }
            *cursor = event.seq;
            match event.payload {
                EventPayload::AgentMessageChunk {
                    turn_id,
                    content: ContentBlock::Text { text },
                } if turn_id.as_str() == turn => {
                    message_chunk(out, session, &text).await?;
                }
                EventPayload::TurnEnded {
                    turn_id,
                    stop_reason,
                    ..
                } if turn_id.as_str() == turn => {
                    return if stop_reason == StopReason::Failed {
                        Err(RpcError::internal(
                            "The shared assistant failed during this turn. The space owner can inspect the session.",
                        ))
                    } else {
                        Ok(json!({"stopReason":stop_reason}))
                    };
                }
                EventPayload::StatusChanged {
                    to: SessionStatus::WaitingApproval,
                    ..
                } => {
                    message_chunk(out, session, "\n[OpenMirasim] Waiting for approval in the space. Ask the person sharing this assistant to review the request.\n").await?;
                }
                EventPayload::StatusChanged {
                    to: SessionStatus::Failed | SessionStatus::Closed,
                    ..
                } => {
                    return Err(RpcError::internal(
                        "The space closed the session or the shared assistant failed.",
                    ));
                }
                _ => {}
            }
        }
        // Hidden events still advance the server's cursor, including an empty page.
        *cursor = page.next_seq;
        if !page.has_more {
            sleep(POLL_INTERVAL).await;
        }
    }
}

pub async fn run(args: AcpArgs) -> io::Result<()> {
    let key = std::env::var("OM_AGENT_SHARE_TOKEN").unwrap_or_default();
    let api = GuestApi::new(&args.server, key.trim()).map_err(io::Error::other)?;
    let (out, mut frames) = mpsc::channel(16);
    let bridge = Bridge {
        api,
        initialized: false,
        sessions: HashMap::new(),
        tasks: JoinSet::new(),
        out,
    };
    let writer = async {
        let mut stdout = tokio::io::stdout();
        while let Some(frame) = frames.recv().await {
            let mut line = serde_json::to_vec(&frame)?;
            line.push(b'\n');
            stdout.write_all(&line).await?;
            stdout.flush().await?;
        }
        io::Result::Ok(())
    };
    tokio::try_join!(bridge.serve(), writer)?;
    Ok(())
}
