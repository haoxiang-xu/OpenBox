//! The OpenBox gateway Goose sees as its only extension (BC-048), served as MCP
//! over loopback HTTP, and a separate dev control surface used to answer
//! approvals, cancel, change policy and read records.
//!
//! Two listeners, two credentials. The gateway token is the only credential in
//! the extension declaration Goose receives, and it authorizes `/mcp` only. The
//! control routes are on their own listener with a control token that is never
//! put into any Goose-visible configuration (only the Host's bootstrap line,
//! read by its parent, carries it). So Goose cannot approve its own calls,
//! cancel other calls or change policy; approval authority stays with the core
//! and whoever holds the control token (PuPu Main).
//!
//! The `/v1/dev/tools/*` control routes are a test surface of the S1 probe; the
//! PuPu dev consumer uses the frozen `/v1/dev/goose/*` API (S0 §4.3) from S2/S3.
//!
//! The request checks mirror `generic_broker::mcp`: exactly one `Host` equal to
//! the bound authority, no `Origin`, exactly one bearer `Authorization`. Tokens
//! are per binding generation; `revoke` makes every later gateway request 401
//! and cancels the generation's open invocations.

use super::core::{AdmitRefusal, Caller, Core};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
struct Gate {
    core: Arc<Core>,
    token: Arc<str>,
    authority: Arc<str>,
    /// Who the gateway's calls are attributed to: in the dev API, the active
    /// run (`session/run/attempt`); `None` when no run is active, and then a
    /// Goose call is refused rather than attributed to whichever run comes next.
    caller: Arc<std::sync::RwLock<Option<String>>>,
    revoked: Arc<AtomicBool>,
    call_timeout: Duration,
    /// Goose tool-call IDs offered by the adapter; evidence only.
    pairing: Option<Arc<super::adapter::Pairing>>,
    /// The current run's tool set (a Builder run serves only the tools its
    /// projection names); `None` serves every tool of the binding.
    allowed: Arc<std::sync::RwLock<Option<Vec<String>>>>,
}

pub struct Gateway {
    gate: Gate,
    control: Gate,
    pub endpoint: String,
    pub control_endpoint: String,
    servers: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        for s in &self.servers {
            s.abort();
        }
    }
}

fn authorized(h: &HeaderMap, g: &Gate) -> bool {
    let auth = format!("Bearer {}", g.token);
    !g.revoked.load(Ordering::Acquire)
        && h.get_all("host").iter().count() == 1
        && h.get("host").and_then(|v| v.to_str().ok()) == Some(&g.authority)
        && !h.contains_key("origin")
        && h.get_all("authorization").iter().count() == 1
        && h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&auth)
}

impl Gate {
    fn permits(&self, tool: &str) -> bool {
        self.allowed
            .read()
            .expect("allowed")
            .as_ref()
            .is_none_or(|set| set.iter().any(|t| t == tool))
    }
}

fn rpc(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
fn rpc_err(id: &Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})).into_response()
}

async fn mcp(State(g): State<Gate>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    if !authorized(&headers, &g) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v["method"].as_str().unwrap_or("");
    if v["jsonrpc"] != "2.0"
        || !v.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "jsonrpc" | "id" | "method" | "params"))
        })
        || (!method.starts_with("notifications/")
            && !(id.is_string() || id.is_i64() || id.is_u64()))
    {
        return rpc_err(&id, -32600, "Invalid request");
    }
    match method {
        "initialize" => rpc(
            &id,
            json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"openbox","version":"1"}}),
        ),
        m if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
        "ping" => rpc(&id, json!({})),
        "tools/list" => rpc(
            &id,
            json!({"tools": g.core.tools().iter().filter(|d| g.permits(d["name"].as_str().unwrap_or(""))).map(|d| json!({
                "name": d["name"], "description": d["description"], "inputSchema": d["input_schema"],
            })).collect::<Vec<_>>()}),
        ),
        "tools/call" => {
            let p = &v["params"];
            let name = p["name"].as_str().unwrap_or("");
            if !p.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "name" | "arguments" | "_meta"))
            }) || p.get("_meta").is_some_and(|x| !x.is_object())
            {
                return rpc_err(&id, -32602, "Invalid arguments");
            }
            let args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let Some(caller_id) = g.caller.read().expect("caller").clone() else {
                return rpc_err(&id, -32000, "No active run");
            };
            if !g.permits(name) {
                return rpc_err(&id, -32602, "Tool not available in this run");
            }
            let caller = Caller {
                kind: "goose_gateway".into(),
                id: caller_id,
            };
            // The MCP call carries no Goose toolCallId; pairing by (tool,
            // arguments SHA-256) is evidence only and `unknown` when ambiguous.
            let goose_call_id = g
                .pairing
                .as_ref()
                .and_then(|p| p.take(name, &super::canon::value_sha256(&args)));
            let (invocation_id, rx) = match g.core.call(caller, name, args, goose_call_id) {
                Ok(v) => v,
                Err(AdmitRefusal::UnknownTool) => return rpc_err(&id, -32602, "Unknown tool"),
                Err(AdmitRefusal::InvalidArguments) => {
                    return rpc_err(&id, -32602, "Invalid arguments");
                }
                Err(AdmitRefusal::Closed) => return rpc_err(&id, -32000, "Binding closed"),
            };
            match tokio::time::timeout(g.call_timeout, rx).await {
                Ok(Ok(reply)) => {
                    let ok = reply.status == "completed";
                    let text = if ok {
                        reply.result.unwrap_or(Value::Null).to_string()
                    } else {
                        json!({
                            "status": reply.status,
                            "error": reply.error.map(|e| json!({"code": e.code, "message": e.message})),
                            "invocation_id": reply.invocation_id,
                        })
                        .to_string()
                    };
                    rpc(
                        &id,
                        json!({"content":[{"type":"text","text":text}],"isError":!ok}),
                    )
                }
                // The receiver is dropped here. Before dispatch the core cancels the
                // approval and dispatches nothing; after dispatch the eventual
                // outcome is recorded `late`. The error says which.
                _ => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let dispatched = g
                        .core
                        .record(&invocation_id)
                        .is_some_and(|r| r.dispatch.is_some());
                    if dispatched {
                        rpc_err(&id, -32000, "Tool outcome unknown")
                    } else {
                        rpc_err(&id, -32001, "Tool call not dispatched")
                    }
                }
            }
        }
        _ => rpc_err(&id, -32601, "Method not found"),
    }
}

/// The S1 probe's control surface (`/v1/dev/tools/*`): compiled into debug
/// builds and tests only, so a release Host has no such routes at all.
#[cfg(any(test, debug_assertions))]
mod control {
    use super::super::core::{Decision, Policy, Respond};
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RespondBody {
        binding_id: String,
        binding_generation: u64,
        invocation_id: String,
        approval_id: String,
        arguments_sha256: String,
        decision: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CancelBody {
        invocation_id: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PolicyBody {
        revision: String,
        needs_approval: Vec<String>,
        deny: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DirectBody {
        caller_id: String,
        tool: String,
        arguments: Value,
    }

    pub(super) async fn control_records(State(g): State<Gate>, headers: HeaderMap) -> Response {
        if !authorized(&headers, &g) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        Json(g.core.snapshot()).into_response()
    }

    pub(super) async fn control_respond(
        State(g): State<Gate>,
        headers: HeaderMap,
        raw: axum::body::Bytes,
    ) -> Response {
        // Authorization is checked before the body is parsed.
        if !authorized(&headers, &g) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let b: RespondBody = match serde_json::from_slice(&raw) {
            Ok(b) => b,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        };
        let decision = match b.decision.as_str() {
            "approve" => Decision::Approve,
            "deny" => Decision::Deny,
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"refused":"invalid_decision"})),
                )
                    .into_response();
            }
        };
        let req = Respond {
            binding_id: b.binding_id,
            binding_generation: b.binding_generation,
            invocation_id: b.invocation_id,
            approval_id: b.approval_id,
            arguments_sha256: b.arguments_sha256,
            decision,
        };
        match g.core.respond(&req) {
            Ok(()) => Json(json!({"accepted": true})).into_response(),
            Err(r) => (StatusCode::CONFLICT, Json(json!({"refused": r.code()}))).into_response(),
        }
    }

    pub(super) async fn control_cancel(
        State(g): State<Gate>,
        headers: HeaderMap,
        raw: axum::body::Bytes,
    ) -> Response {
        // Authorization is checked before the body is parsed.
        if !authorized(&headers, &g) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let b: CancelBody = match serde_json::from_slice(&raw) {
            Ok(b) => b,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        };
        Json(json!({"cancel_requested": g.core.cancel(&b.invocation_id)})).into_response()
    }

    /// Install a new policy revision; open approvals are cancelled, never carried over.
    pub(super) async fn control_policy(
        State(g): State<Gate>,
        headers: HeaderMap,
        raw: axum::body::Bytes,
    ) -> Response {
        // Authorization is checked before the body is parsed.
        if !authorized(&headers, &g) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let b: PolicyBody = match serde_json::from_slice(&raw) {
            Ok(b) => b,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        };
        g.core.set_policy(Policy {
            revision: b.revision,
            needs_approval: b.needs_approval.into_iter().collect(),
            deny: b.deny.into_iter().collect(),
        });
        Json(json!({"installed": true})).into_response()
    }

    /// A direct (non-Goose) entry into the same core, for AC-069 equivalence.
    pub(super) async fn control_direct(
        State(g): State<Gate>,
        headers: HeaderMap,
        raw: axum::body::Bytes,
    ) -> Response {
        // Authorization is checked before the body is parsed.
        if !authorized(&headers, &g) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let b: DirectBody = match serde_json::from_slice(&raw) {
            Ok(b) => b,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        };
        let caller = Caller {
            kind: "direct".into(),
            id: b.caller_id,
        };
        match g.core.call(caller, &b.tool, b.arguments, None) {
            Ok((id, rx)) => match tokio::time::timeout(g.call_timeout, rx).await {
                Ok(Ok(r)) => Json(json!({
                    "invocation_id": r.invocation_id, "status": r.status, "result": r.result,
                    "error": r.error.map(|e| json!({"code": e.code, "message": e.message})),
                }))
                .into_response(),
                _ => Json(json!({"invocation_id": id, "status": "pending"})).into_response(),
            },
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"refused": format!("{e:?}")})),
            )
                .into_response(),
        }
    }
}

async fn bind() -> std::io::Result<(tokio::net::TcpListener, String)> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let authority = listener.local_addr()?.to_string();
    Ok((listener, authority))
}

impl Gateway {
    /// The MCP gateway alone: no control listener, no control token. This is
    /// what the dev Host API (`--dev-goose`) uses, so whoever can read its
    /// bootstrap line still has to go through the dev API's per-run checks.
    pub async fn start(
        core: Arc<Core>,
        caller_id: &str,
        call_timeout: Duration,
        pairing: Option<Arc<super::adapter::Pairing>>,
    ) -> std::io::Result<Self> {
        Self::start_inner(core, caller_id, call_timeout, pairing, false).await
    }

    /// The MCP gateway plus the `/v1/dev/tools/*` control surface (records,
    /// respond, cancel, direct, policy) with its own token. Test surface of the
    /// S1 tools probe only (`--goose-dev-tools-probe`); never mounted by
    /// `--dev-goose`. Compiled into debug builds and tests only: a release Host
    /// has no way to mount it.
    #[cfg(any(test, debug_assertions))]
    pub async fn start_with_test_control(
        core: Arc<Core>,
        caller_id: &str,
        call_timeout: Duration,
        pairing: Option<Arc<super::adapter::Pairing>>,
    ) -> std::io::Result<Self> {
        Self::start_inner(core, caller_id, call_timeout, pairing, true).await
    }

    async fn start_inner(
        core: Arc<Core>,
        caller_id: &str,
        call_timeout: Duration,
        pairing: Option<Arc<super::adapter::Pairing>>,
        with_control: bool,
    ) -> std::io::Result<Self> {
        let (mcp_listener, mcp_authority) = bind().await?;
        // Only the test control surface gets a listener; without it nothing but
        // `/mcp` is ever bound.
        let control_bound = if with_control {
            Some(bind().await?)
        } else {
            None
        };
        let control_authority = control_bound
            .as_ref()
            .map(|(_, a)| a.clone())
            .unwrap_or_default();
        let caller = Arc::new(std::sync::RwLock::new(Some(caller_id.to_owned())));
        let gate = Gate {
            core: core.clone(),
            token: super::canon::random_id()?.into(),
            authority: mcp_authority.clone().into(),
            caller: caller.clone(),
            revoked: Arc::new(AtomicBool::new(false)),
            call_timeout,
            pairing,
            allowed: Arc::new(std::sync::RwLock::new(None)),
        };
        let control = Gate {
            core,
            token: super::canon::random_id()?.into(),
            authority: control_authority.clone().into(),
            caller: caller.clone(),
            // The control surface outlives a revoked gateway token: the parent
            // still reads records after the generation ends.
            revoked: Arc::new(AtomicBool::new(false)),
            call_timeout,
            pairing: None,
            allowed: Arc::new(std::sync::RwLock::new(None)),
        };
        let mcp_router = Router::new()
            .route("/mcp", post(mcp))
            .layer(axum::extract::DefaultBodyLimit::max(262_144))
            .with_state(gate.clone());
        #[cfg(any(test, debug_assertions))]
        let control_router = Router::new()
            .route("/v1/dev/tools/records", post(control::control_records))
            .route("/v1/dev/tools/respond", post(control::control_respond))
            .route("/v1/dev/tools/cancel", post(control::control_cancel))
            .route("/v1/dev/tools/direct", post(control::control_direct))
            .route("/v1/dev/tools/policy", post(control::control_policy))
            .layer(axum::extract::DefaultBodyLimit::max(262_144))
            .with_state(control.clone());
        #[cfg(not(any(test, debug_assertions)))]
        let control_router = Router::new();
        let mut servers = vec![tokio::spawn(async move {
            let _ = axum::serve(mcp_listener, mcp_router).await;
        })];
        let mut control_endpoint = String::new();
        if let Some((control_listener, control_authority)) = control_bound {
            control_endpoint = format!("http://{control_authority}");
            servers.push(tokio::spawn(async move {
                let _ = axum::serve(control_listener, control_router).await;
            }));
        }
        Ok(Self {
            gate,
            control,
            endpoint: format!("http://{mcp_authority}/mcp"),
            control_endpoint,
            servers,
        })
    }

    /// Attribute later Goose calls to this caller, or refuse them (`None`).
    pub fn set_caller(&self, caller: Option<String>) {
        *self.gate.caller.write().expect("caller") = caller;
    }

    /// The gateway token (also inside `declaration`). Authorizes `/mcp` only.
    pub fn token(&self) -> &str {
        &self.gate.token
    }

    /// Restrict the gateway to one run's tool set, or lift the restriction.
    pub fn restrict(&self, tools: Option<Vec<String>>) {
        *self.gate.allowed.write().expect("allowed") = tools;
    }

    /// The control token (test control surface only). Never part of any
    /// Goose-visible configuration; `None` when no control surface is served.
    pub fn control_token(&self) -> Option<&str> {
        (!self.control_endpoint.is_empty()).then_some(&*self.control.token)
    }

    /// The extension declaration the Goose adapter puts into the recipe or
    /// `_meta.enabledExtensions` (streamable HTTP with a bearer header).
    pub fn declaration(&self) -> Value {
        json!({"type":"streamable_http","name":"openbox","uri":self.endpoint,
               "headers":{"Authorization":format!("Bearer {}", self.gate.token)}})
    }

    /// End of the binding generation: the gateway token stops working and open
    /// invocations are cancelled.
    pub fn revoke(&self) {
        self.gate.revoked.store(true, Ordering::Release);
        self.gate.core.close();
    }
}
