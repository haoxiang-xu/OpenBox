//! Explicit, in-memory development MCP boundary. No provider or CLI is started.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, oneshot};

const FIXTURE: &str = "27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726";
#[derive(Clone)]
struct Lab {
    control: String,
    tool: String,
    authority: String,
    approval_timeout: Duration,
    inner: Arc<Mutex<Inner>>,
}
#[derive(Default)]
struct Inner {
    run: Option<Run>,
    pending: Option<Pending>,
}
struct Run {
    chat: String,
    id: String,
    state: &'static str,
    history: Vec<Value>,
    receipt: Option<Value>,
}
struct Pending {
    id: String,
    request_id: String,
    input: String,
    alive: Arc<AtomicBool>,
    reply: oneshot::Sender<bool>,
}
struct Disconnect {
    alive: Arc<AtomicBool>,
    inner: Arc<Mutex<Inner>>,
    id: String,
}
impl Drop for Disconnect {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let inner = self.inner.clone();
        let id = self.id.clone();
        tokio::spawn(async move {
            let mut state = inner.lock().await;
            if state.pending.as_ref().is_some_and(|p| p.id == id) {
                state.pending = None;
                if let Some(run) = state.run.as_mut() {
                    run.state = "unknown";
                }
            }
        });
    }
}
fn random_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("randomness unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn error(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"error":msg}))).into_response()
}
fn authorized(h: &HeaderMap, token: &str, authority: &str) -> bool {
    let expected = format!("Bearer {token}");
    let mut values = h.get_all("authorization").iter();
    let supplied = values.next().map(|v| v.as_bytes()).unwrap_or_default();
    let matches = supplied.len() == expected.len()
        && supplied
            .iter()
            .zip(expected.as_bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    h.get_all("host").iter().count() == 1
        && h.get("host").and_then(|v| v.to_str().ok()) == Some(authority)
        && !h.contains_key("origin")
        && values.next().is_none()
        && matches
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    chat_id: String,
    run_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    chat_id: String,
    run_id: String,
    approval_id: String,
    decision: String,
}
fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
async fn start(State(s): State<Lab>, h: HeaderMap, Json(b): Json<Binding>) -> Response {
    if !authorized(&h, &s.control, &s.authority) {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    if b.chat_id.is_empty() || b.chat_id.len() > 128 || !valid_id(&b.run_id) {
        return error(StatusCode::BAD_REQUEST, "InvalidRequest");
    }
    let mut i = s.inner.lock().await;
    if i.run
        .as_ref()
        .is_some_and(|run| !matches!(run.state, "completed" | "denied" | "cancelled"))
    {
        return error(StatusCode::CONFLICT, "RunExists");
    }
    i.run = Some(Run {
        chat: b.chat_id,
        id: b.run_id.clone(),
        state: "running",
        history: vec![],
        receipt: None,
    });
    Json(json!({"run_id":b.run_id})).into_response()
}
async fn poll(State(s): State<Lab>, h: HeaderMap, Json(b): Json<Binding>) -> Response {
    if !authorized(&h, &s.control, &s.authority) {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let i = s.inner.lock().await;
    let Some(r) = i
        .run
        .as_ref()
        .filter(|r| r.chat == b.chat_id && r.id == b.run_id)
    else {
        return error(StatusCode::NOT_FOUND, "UnknownRun");
    };
    let approval = i
        .pending
        .as_ref()
        .filter(|p| p.alive.load(Ordering::Acquire))
        .map(|p| json!({"id":p.id,"tool":"sha256_bytes","arguments":{"input_base64":p.input}}));
    Json(json!({"state":r.state,"approval":approval,"approval_history":r.history,"receipt":r.receipt})).into_response()
}
async fn respond(State(s): State<Lab>, h: HeaderMap, Json(b): Json<Decision>) -> Response {
    if !authorized(&h, &s.control, &s.authority) {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    if !matches!(b.decision.as_str(), "allow" | "deny") {
        return error(StatusCode::BAD_REQUEST, "InvalidDecision");
    }
    let mut i = s.inner.lock().await;
    if !i
        .run
        .as_ref()
        .is_some_and(|r| r.chat == b.chat_id && r.id == b.run_id && r.state == "approval")
        || !i
            .pending
            .as_ref()
            .is_some_and(|p| p.id == b.approval_id && p.alive.load(Ordering::Acquire))
    {
        return error(StatusCode::CONFLICT, "StaleApproval");
    }
    let p = i.pending.take().expect("checked");
    let allow = b.decision == "allow";
    let r = i.run.as_mut().expect("checked");
    r.state = if allow { "executing" } else { "denied" };
    r.history.push(json!({"id":p.id,"tool":"sha256_bytes","arguments":{"input_base64":p.input},"decision":b.decision,"request_id":p.request_id}));
    if p.reply.send(allow).is_err() {
        r.state = "unknown";
        return error(StatusCode::CONFLICT, "OutcomeUnknown");
    }
    Json(json!({"ok":true})).into_response()
}
async fn cancel(State(s): State<Lab>, h: HeaderMap, Json(b): Json<Binding>) -> Response {
    if !authorized(&h, &s.control, &s.authority) {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let mut i = s.inner.lock().await;
    if !i.run.as_ref().is_some_and(|r| {
        r.chat == b.chat_id
            && r.id == b.run_id
            && matches!(r.state, "running" | "approval" | "executing")
    }) {
        return error(StatusCode::CONFLICT, "StaleRun");
    }
    if let Some(p) = i.pending.take() {
        let _ = p.reply.send(false);
    }
    i.run.as_mut().expect("checked").state = "cancelled";
    Json(json!({"ok":true})).into_response()
}
fn rpc(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
fn rpc_err(id: &Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})).into_response()
}
async fn mcp(State(s): State<Lab>, h: HeaderMap, Json(v): Json<Value>) -> Response {
    if !authorized(&h, &s.tool, &s.authority) {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v["method"].as_str().unwrap_or("");
    let id_valid = id.is_string() || id.as_i64().is_some() || id.as_u64().is_some();
    let envelope_valid = v.as_object().is_some_and(|object| {
        object
            .keys()
            .all(|key| matches!(key.as_str(), "jsonrpc" | "id" | "method" | "params"))
    });
    if v["jsonrpc"] != "2.0"
        || !envelope_valid
        || (method == "notifications/initialized" && !id.is_null())
        || (method != "notifications/initialized" && !id_valid)
    {
        return rpc_err(&id, -32600, "Invalid request");
    }
    match method {
        "initialize" => rpc(
            &id,
            json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"pupu-offline-callable","version":"1"}}),
        ),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => rpc(
            &id,
            json!({"tools":[{"name":"sha256_bytes","description":"Offline deterministic SHA-256 callable","inputSchema":{"type":"object","properties":{"input_base64":{"type":"string"}},"required":["input_base64"],"additionalProperties":false}}]}),
        ),
        "tools/call" => {
            let params = &v["params"];
            // MCP _meta is accepted only as an object and has no authority.
            if !params.as_object().is_some_and(|object| {
                object
                    .keys()
                    .all(|key| matches!(key.as_str(), "name" | "arguments" | "_meta"))
            }) || params.get("_meta").is_some_and(|meta| !meta.is_object())
            {
                return rpc_err(&id, -32602, "Invalid arguments");
            }
            let args = &params["arguments"];
            let Some(input) = args.get("input_base64").and_then(Value::as_str) else {
                return rpc_err(&id, -32602, "Invalid arguments");
            };
            if v["params"]["name"] != "sha256_bytes"
                || args.as_object().is_none_or(|m| m.len() != 1)
                || input.len() > 5464
            {
                return rpc_err(&id, -32602, "Invalid arguments");
            }
            let Ok(bytes) = STANDARD.decode(input) else {
                return rpc_err(&id, -32602, "Invalid arguments");
            };
            if bytes.len() > 4096 {
                return rpc_err(&id, -32602, "Invalid arguments");
            }
            let (tx, rx) = oneshot::channel();
            let alive = Arc::new(AtomicBool::new(true));
            let aid = match random_id() {
                Ok(x) => x,
                Err(_) => return rpc_err(&id, -32603, "Unavailable"),
            };
            let request_id = match random_id() {
                Ok(x) => x,
                Err(_) => return rpc_err(&id, -32603, "Unavailable"),
            };
            let _disconnect = Disconnect {
                alive: alive.clone(),
                inner: s.inner.clone(),
                id: aid.clone(),
            };
            {
                let mut i = s.inner.lock().await;
                if i.pending.is_some() || !i.run.as_ref().is_some_and(|r| r.state == "running") {
                    return rpc_err(&id, -32000, "Run unavailable");
                }
                i.run.as_mut().expect("checked").state = "approval";
                i.pending = Some(Pending {
                    id: aid.clone(),
                    request_id: request_id.clone(),
                    input: input.into(),
                    alive,
                    reply: tx,
                });
            }
            let approved = tokio::time::timeout(s.approval_timeout, rx).await;
            let mut i = s.inner.lock().await;
            if i.pending.as_ref().is_some_and(|p| p.id == aid) {
                i.pending = None;
                if let Some(r) = i.run.as_mut() {
                    r.state = "unknown";
                }
            }
            if !matches!(approved, Ok(Ok(true)))
                || !i.run.as_ref().is_some_and(|run| run.state == "executing")
            {
                return rpc(
                    &id,
                    json!({"content":[{"type":"text","text":"Denied or cancelled"}],"isError":true}),
                );
            }
            let receipt = json!({"status":"completed","scope":"passive_callable_fixture_only","request_id":request_id,"fixture":"sha256_bytes","fixture_revision":1,"fixture_digest":FIXTURE,"input_bytes":bytes.len(),"algorithm":"sha256","digest":format!("{:x}",Sha256::digest(&bytes)),"execution_backend":"offline_host_in_memory"});
            if let Some(r) = i.run.as_mut() {
                if let Some(entry) = r
                    .history
                    .iter_mut()
                    .find(|entry| entry["id"] == aid && entry["request_id"] == request_id)
                {
                    entry["receipt"] = receipt.clone();
                } else {
                    r.state = "unknown";
                    return rpc_err(&id, -32603, "Receipt correlation failed");
                }
                r.receipt = Some(receipt.clone());
                r.state = "completed";
            }
            rpc(
                &id,
                json!({"content":[{"type":"text","text":receipt.to_string()}],"structuredContent":receipt}),
            )
        }
        _ => rpc_err(&id, -32601, "Method not found"),
    }
}
// ChatLab is driven only by the macOS arm64 offline ACP session owner.
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code)
)]
pub(crate) struct ChatLab {
    lab: Lab,
    endpoint: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for ChatLab {
    fn drop(&mut self) {
        self.server.abort();
    }
}
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code)
)]
impl ChatLab {
    pub async fn new() -> Result<Self, String> {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| e.to_string())?;
        let authority = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let lab = Lab {
            control: random_id().map_err(|e| e.to_string())?,
            tool: random_id().map_err(|e| e.to_string())?,
            authority: authority.clone(),
            approval_timeout: Duration::from_secs(30),
            inner: Arc::new(Mutex::new(Inner::default())),
        };
        let router = Router::new()
            .route("/mcp", post(mcp))
            .layer(axum::extract::DefaultBodyLimit::max(16384))
            .with_state(lab.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            lab,
            endpoint: format!("http://{authority}/mcp"),
            server,
        })
    }
    pub fn declaration(&self) -> Value {
        json!({"type":"http","name":"pupu_callable","url":self.endpoint,"headers":[{"name":"Authorization","value":format!("Bearer {}",self.lab.tool)}]})
    }
    fn control_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "host",
            self.lab.authority.parse().expect("loopback authority"),
        );
        headers.insert(
            "authorization",
            format!("Bearer {}", self.lab.control)
                .parse()
                .expect("generated token"),
        );
        headers
    }
    async fn body(response: Response) -> Result<Value, String> {
        if !response.status().is_success() {
            return Err("tool operation rejected".into());
        }
        let bytes = axum::body::to_bytes(response.into_body(), 16384)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
    pub async fn start(&self, chat: &str, rid: &str) -> Result<(), String> {
        Self::body(
            start(
                State(self.lab.clone()),
                self.control_headers(),
                Json(Binding {
                    chat_id: chat.into(),
                    run_id: rid.into(),
                }),
            )
            .await,
        )
        .await
        .map(|_| ())
    }
    pub async fn finish_empty(&self, chat: &str, rid: &str) {
        let mut inner = self.lab.inner.lock().await;
        if !inner
            .run
            .as_ref()
            .is_some_and(|run| run.chat == chat && run.id == rid)
        {
            return;
        }
        if let Some(pending) = inner.pending.take() {
            pending.alive.store(false, Ordering::Release);
            let _ = pending.reply.send(false);
            inner.run.as_mut().expect("checked").state = "unknown";
        } else if let Some(run) = inner.run.as_mut() {
            if run.state == "running" {
                run.state = "completed";
            } else if run.state == "executing" {
                run.state = "unknown";
            }
        }
    }
    pub async fn poll(&self, chat: &str, rid: &str) -> Result<Value, String> {
        Self::body(
            poll(
                State(self.lab.clone()),
                self.control_headers(),
                Json(Binding {
                    chat_id: chat.into(),
                    run_id: rid.into(),
                }),
            )
            .await,
        )
        .await
    }
    pub async fn respond(
        &self,
        chat: &str,
        rid: &str,
        aid: &str,
        decision: &str,
    ) -> Result<Value, String> {
        Self::body(
            respond(
                State(self.lab.clone()),
                self.control_headers(),
                Json(Decision {
                    chat_id: chat.into(),
                    run_id: rid.into(),
                    approval_id: aid.into(),
                    decision: decision.into(),
                }),
            )
            .await,
        )
        .await
    }
}
pub async fn run(args: &[String]) -> io::Result<()> {
    if args.len() != 2 || io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "offline tool lab requires private stdout",
        ));
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let authority = listener.local_addr()?.to_string();
    let state = Lab {
        control: random_id()?,
        tool: random_id()?,
        authority: authority.clone(),
        approval_timeout: Duration::from_secs(30),
        inner: Arc::new(Mutex::new(Inner::default())),
    };
    let out = json!({"endpoint":format!("http://{authority}"),"token":state.control,"mcp_endpoint":format!("http://{authority}/mcp"),"mcp_token":state.tool});
    serde_json::to_writer(io::stdout().lock(), &out)?;
    println!();
    io::stdout().flush()?;
    let router = Router::new()
        .route("/mcp", post(mcp))
        .route("/v1/offline/start", post(start))
        .route("/v1/offline/poll", post(poll))
        .route("/v1/offline/respond", post(respond))
        .route("/v1/offline/cancel", post(cancel))
        .layer(axum::extract::DefaultBodyLimit::max(16384))
        .with_state(state);
    axum::serve(listener, router).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn session_bearer_approval_allow_deny_and_stale_token() {
        let old = ChatLab::new().await.unwrap();
        let chat = ChatLab::new().await.unwrap();
        let rid = "1".repeat(32);
        chat.start("chat", &rid).await.unwrap();
        let mut stale = HeaderMap::new();
        stale.insert("host", chat.lab.authority.parse().unwrap());
        stale.insert(
            "authorization",
            format!("Bearer {}", old.lab.tool).parse().unwrap(),
        );
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sha256_bytes","arguments":{"input_base64":"YWJj"}}});
        assert_eq!(
            mcp(State(chat.lab.clone()), stale, Json(request.clone()))
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        for decision in ["allow", "deny"] {
            if decision == "deny" {
                chat.start("chat", &"2".repeat(32)).await.unwrap();
            }
            let active = if decision == "allow" {
                rid.clone()
            } else {
                "2".repeat(32)
            };
            let target = chat.lab.clone();
            let mut headers = HeaderMap::new();
            headers.insert("host", target.authority.parse().unwrap());
            headers.insert(
                "authorization",
                format!("Bearer {}", target.tool).parse().unwrap(),
            );
            let input = request.clone();
            let task = tokio::spawn(async move { mcp(State(target), headers, Json(input)).await });
            let aid = loop {
                if let Some(id) = chat
                    .lab
                    .inner
                    .lock()
                    .await
                    .pending
                    .as_ref()
                    .map(|p| p.id.clone())
                {
                    break id;
                }
                tokio::task::yield_now().await;
            };
            chat.respond("chat", &active, &aid, decision).await.unwrap();
            assert_eq!(task.await.unwrap().status(), StatusCode::OK);
            let snapshot = chat.poll("chat", &active).await.unwrap();
            assert_eq!(snapshot["approval_history"][0]["decision"], decision);
            assert_eq!(snapshot["receipt"].is_object(), decision == "allow");
            assert!(chat.respond("chat", &active, &aid, decision).await.is_err());
        }
    }
    #[tokio::test]
    async fn producer_finish_fences_pending_approval() {
        let chat = ChatLab::new().await.unwrap();
        let rid = "0".repeat(32);
        chat.start("chat", &rid).await.unwrap();
        let target = chat.lab.clone();
        let mut headers = HeaderMap::new();
        headers.insert("host", target.authority.parse().unwrap());
        headers.insert(
            "authorization",
            format!("Bearer {}", target.tool).parse().unwrap(),
        );
        let task = tokio::spawn(async move {
            mcp(State(target), headers, Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sha256_bytes","arguments":{"input_base64":"YWJj"}}}))).await
        });
        let aid = loop {
            if let Some(id) = chat
                .lab
                .inner
                .lock()
                .await
                .pending
                .as_ref()
                .map(|p| p.id.clone())
            {
                break id;
            }
            tokio::task::yield_now().await;
        };
        chat.finish_empty("chat", &rid).await;
        assert_eq!(task.await.unwrap().status(), StatusCode::OK);
        assert!(chat.respond("chat", &rid, &aid, "allow").await.is_err());
        let snapshot = chat.poll("chat", &rid).await.unwrap();
        assert_eq!(snapshot["state"], "unknown");
        assert!(snapshot["approval"].is_null());
        assert!(snapshot["receipt"].is_null());
    }
    #[tokio::test]
    async fn timeout_never_executes_or_accepts_late_approval() {
        let lab = Lab {
            control: "control".into(),
            tool: "tool".into(),
            authority: "127.0.0.1:1".into(),
            approval_timeout: Duration::from_millis(10),
            inner: Arc::new(Mutex::new(Inner::default())),
        };
        {
            let mut state = lab.inner.lock().await;
            state.run = Some(Run {
                chat: "chat".into(),
                id: "0".repeat(32),
                state: "running",
                history: vec![],
                receipt: None,
            });
        }
        let mut headers = HeaderMap::new();
        headers.insert("host", "127.0.0.1:1".parse().unwrap());
        headers.insert("authorization", "Bearer tool".parse().unwrap());
        let target = lab.clone();
        let task = tokio::spawn(async move {
            mcp(State(target),headers,Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sha256_bytes","arguments":{"input_base64":"YWJj"}}}))).await
        });
        let approval_id = loop {
            if let Some(id) = lab
                .inner
                .lock()
                .await
                .pending
                .as_ref()
                .map(|p| p.id.clone())
            {
                break id;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(task.await.unwrap().status(), StatusCode::OK);
        let mut control_headers = HeaderMap::new();
        control_headers.insert("host", "127.0.0.1:1".parse().unwrap());
        control_headers.insert("authorization", "Bearer control".parse().unwrap());
        let late = respond(
            State(lab.clone()),
            control_headers,
            Json(Decision {
                chat_id: "chat".into(),
                run_id: "0".repeat(32),
                approval_id,
                decision: "allow".into(),
            }),
        )
        .await;
        assert_eq!(late.status(), StatusCode::CONFLICT);
        let state = lab.inner.lock().await;
        assert!(state.pending.is_none());
        let run = state.run.as_ref().unwrap();
        assert_eq!(run.state, "unknown");
        assert!(run.receipt.is_none());
        assert!(run.history.is_empty());
    }
}
