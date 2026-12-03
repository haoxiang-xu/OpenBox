//! Per-chat MCP broker. Execution remains in the trusted main process.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, oneshot};

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    pub toolkit_id: String,
}
#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolBinding {
    pub schema: String,
    pub binding_id: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_digest: Option<String>,
    pub tools: Vec<Tool>,
}
impl ToolBinding {
    pub fn valid(&self) -> bool {
        (self.schema == "openbox.tools.binding.v1" && self.scope_digest.is_none()
            || self.schema == "openbox.tools.binding.v2"
                && self.scope_digest.as_ref().is_some_and(|v| {
                    v.len() == 64
                        && v.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                }))
            && valid_text(&self.binding_id, 128)
            && valid_text(&self.revision, 128)
            && !self.tools.is_empty()
            && self.tools.len() <= 128
            && self.tools.iter().all(|t| {
                valid_text(&t.name, 128)
                    && t.name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    && valid_text(&t.toolkit_id, 128)
                    && t.description.len() <= 4096
                    && t.input_schema.is_object()
            })
            && self
                .tools
                .iter()
                .enumerate()
                .all(|(i, t)| !self.tools[..i].iter().any(|x| x.name == t.name))
    }
    pub fn contains(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }
}
fn valid_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn id() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "randomness unavailable".to_owned())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}
struct Call {
    call_id: String,
    name: String,
    arguments: Value,
    claim_id: Option<String>,
    interaction: Option<Value>,
    decision: Option<String>,
    reply: oneshot::Sender<Value>,
    alive: Arc<AtomicBool>,
}
struct Inner {
    active: bool,
    pending: Option<Call>,
    history: Vec<Value>,
    tool_history: Vec<Value>,
    unknown: bool,
}
#[derive(Clone)]
struct Broker {
    token: String,
    authority: String,
    chat: String,
    run: String,
    binding: ToolBinding,
    inner: Arc<Mutex<Inner>>,
}
struct CallGuard {
    inner: Arc<Mutex<Inner>>,
    call_id: String,
    alive: Arc<AtomicBool>,
}
impl Drop for CallGuard {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let inner = self.inner.clone();
        let call_id = self.call_id.clone();
        tokio::spawn(async move {
            let mut s = inner.lock().await;
            if s.pending.as_ref().is_some_and(|p| p.call_id == call_id) {
                s.pending = None;
                s.unknown = true;
            }
        });
    }
}
pub struct GenericToolLab {
    broker: Broker,
    endpoint: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for GenericToolLab {
    fn drop(&mut self) {
        self.server.abort();
    }
}
fn rpc(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
fn rpc_err(id: &Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})).into_response()
}
async fn mcp(State(b): State<Broker>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    let auth = format!("Bearer {}", b.token);
    if headers.get_all("host").iter().count() != 1
        || headers.get("host").and_then(|h| h.to_str().ok()) != Some(&b.authority)
        || headers.contains_key("origin")
        || headers.get_all("authorization").iter().count() != 1
        || headers.get("authorization").and_then(|h| h.to_str().ok()) != Some(&auth)
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v["method"].as_str().unwrap_or("");
    if v["jsonrpc"] != "2.0"
        || !v.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "jsonrpc" | "id" | "method" | "params"))
        })
        || (method != "notifications/initialized"
            && !(id.is_string() || id.is_i64() || id.is_u64()))
    {
        return rpc_err(&id, -32600, "Invalid request");
    }
    match method {
        "initialize" => rpc(
            &id,
            json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"pupu-tools","version":"1"}}),
        ),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => rpc(
            &id,
            json!({"tools":b.binding.tools.iter().map(|t|json!({"name":t.name,"description":t.description,"inputSchema":t.input_schema})).collect::<Vec<_>>()}),
        ),
        "tools/call" => {
            let p = &v["params"];
            let name = p["name"].as_str().unwrap_or("");
            let args = p["arguments"].clone();
            if !p.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "name" | "arguments" | "_meta"))
            }) || p.get("_meta").is_some_and(|x| !x.is_object())
                || !b.binding.contains(name)
                || !args.is_object()
                || args.to_string().len() > 65536
            {
                return rpc_err(&id, -32602, "Invalid arguments");
            }
            let call_id = match id_fn() {
                Ok(x) => x,
                Err(_) => return rpc_err(&id, -32603, "Unavailable"),
            };
            let (tx, rx) = oneshot::channel();
            let alive = Arc::new(AtomicBool::new(true));
            {
                let mut s = b.inner.lock().await;
                if !s.active || s.pending.is_some() || s.unknown {
                    return rpc_err(&id, -32000, "Run unavailable");
                }
                s.pending = Some(Call {
                    call_id: call_id.clone(),
                    name: name.into(),
                    arguments: args,
                    claim_id: None,
                    interaction: None,
                    decision: None,
                    reply: tx,
                    alive: alive.clone(),
                });
            }
            let _guard = CallGuard {
                inner: b.inner.clone(),
                call_id: call_id.clone(),
                alive,
            };
            match tokio::time::timeout(Duration::from_secs(300), rx).await {
                Ok(Ok(result)) => rpc(&id, result),
                _ => {
                    let mut s = b.inner.lock().await;
                    if s.pending.as_ref().is_some_and(|p| p.call_id == call_id) {
                        s.pending = None;
                        s.unknown = true;
                    }
                    rpc_err(&id, -32000, "Tool outcome unknown")
                }
            }
        }
        _ => rpc_err(&id, -32601, "Method not found"),
    }
}
fn id_fn() -> Result<String, String> {
    id()
}
impl GenericToolLab {
    pub async fn new(chat: &str, run: &str, binding: ToolBinding) -> Result<Self, String> {
        if !binding.valid() {
            return Err("invalid tool binding".into());
        }
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| e.to_string())?;
        let authority = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let broker = Broker {
            token: id()?,
            authority: authority.clone(),
            chat: chat.into(),
            run: run.into(),
            binding,
            inner: Arc::new(Mutex::new(Inner {
                active: true,
                pending: None,
                history: vec![],
                tool_history: vec![],
                unknown: false,
            })),
        };
        let router = Router::new()
            .route("/mcp", post(mcp))
            .layer(axum::extract::DefaultBodyLimit::max(131072))
            .with_state(broker.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            broker,
            endpoint: format!("http://{authority}/mcp"),
            server,
        })
    }
    pub fn declaration(&self) -> Value {
        json!({"type":"http","name":"pupu_tools","url":self.endpoint,"headers":[{"name":"Authorization","value":format!("Bearer {}",self.broker.token)}]})
    }
    fn check(&self, chat: &str, run: &str) -> Result<(), String> {
        if self.broker.chat == chat && self.broker.run == run {
            Ok(())
        } else {
            Err("stale run".into())
        }
    }
    pub async fn claim(&self, chat: &str, run: &str) -> Result<Value, String> {
        self.check(chat, run)?;
        let mut s = self.broker.inner.lock().await;
        if !s.active || s.unknown {
            return Err("run unavailable".into());
        }
        let Some(p) = s.pending.as_mut() else {
            return Ok(json!({"claim":null}));
        };
        if !p.alive.load(Ordering::Acquire) {
            return Err("run unavailable".into());
        }
        if p.claim_id.is_some() {
            return Ok(json!({"claim":null}));
        }
        let claim = id()?;
        p.claim_id = Some(claim.clone());
        Ok(
            json!({"claim":{"claim_id":claim,"chat_id":chat,"run_id":run,"call_id":p.call_id,"binding_id":self.broker.binding.binding_id,"name":p.name,"arguments":p.arguments}}),
        )
    }
    pub async fn update(
        &self,
        chat: &str,
        run: &str,
        claim: &str,
        kind: &str,
        data: Value,
    ) -> Result<Value, String> {
        self.check(chat, run)?;
        let mut s = self.broker.inner.lock().await;
        if !s.active || s.unknown {
            return Err("run unavailable".into());
        }
        let p = s
            .pending
            .as_mut()
            .filter(|p| p.claim_id.as_deref() == Some(claim) && p.alive.load(Ordering::Acquire))
            .ok_or("stale claim")?;
        match kind {
            "interaction" => {
                if p.interaction.is_some()
                    || !data.as_object().is_some_and(|o| {
                        o.len() == 5
                            && [
                                "id",
                                "tool",
                                "arguments",
                                "interact_type",
                                "interact_config",
                            ]
                            .iter()
                            .all(|k| o.contains_key(*k))
                    })
                    || !valid_text(data["id"].as_str().unwrap_or(""), 128)
                    || data["tool"] != p.name
                    || !data["arguments"].is_object()
                    || data["arguments"].to_string().len() > 65536
                    || !matches!(
                        data["interact_type"].as_str(),
                        Some("confirmation" | "code_diff")
                    )
                    || !data["interact_config"].is_object()
                {
                    return Err("invalid interaction".into());
                }
                p.interaction = Some(data);
                p.decision = None;
            }
            "result" => {
                if !data.as_object().is_some_and(|o| {
                    o.len() == 3
                        && ["content", "isError", "receipt"]
                            .iter()
                            .all(|k| o.contains_key(*k))
                }) || !data["content"].is_array()
                    || !data["isError"].is_boolean()
                    || !data["receipt"].as_object().is_some_and(|o| {
                        o.len() == 12
                            && [
                                "schema",
                                "chat_id",
                                "operation_id",
                                "call_id",
                                "binding_id",
                                "descriptor_digest",
                                "toolkit_id",
                                "tool_name",
                                "arguments_sha256",
                                "result_sha256",
                                "status",
                                "result",
                            ]
                            .iter()
                            .all(|k| o.contains_key(*k))
                    })
                    || data["receipt"]["schema"] != "openbox.tool.receipt.v1"
                    || data["receipt"]["chat_id"] != chat
                    || data["receipt"]["operation_id"] != run
                    || data["receipt"]["call_id"] != p.call_id
                    || data["receipt"]["binding_id"] != self.broker.binding.binding_id
                    || data["receipt"]["descriptor_digest"] != self.broker.binding.revision
                    || data["receipt"]["tool_name"] != p.name
                    || !self
                        .broker
                        .binding
                        .tools
                        .iter()
                        .any(|t| t.name == p.name && data["receipt"]["toolkit_id"] == t.toolkit_id)
                    || !matches!(
                        data["receipt"]["status"].as_str(),
                        Some("completed" | "failed" | "unknown")
                    )
                    || !["arguments_sha256", "result_sha256"].iter().all(|k| {
                        data["receipt"][k].as_str().is_some_and(|v| {
                            v.len() == 64
                                && v.bytes()
                                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                        })
                    })
                    || p.interaction.is_some()
                {
                    return Err("invalid result".into());
                }
                let p = s.pending.take().expect("checked");
                s.tool_history.push(json!({"call_id":p.call_id,"tool":p.name,"arguments":p.arguments,"receipt":data["receipt"]}));
                if let Some(entry) = s
                    .history
                    .iter_mut()
                    .rev()
                    .find(|h| h["call_id"] == p.call_id)
                {
                    entry["receipt"] = data["receipt"].clone();
                }
                let unknown = data["receipt"]["status"] == "unknown";
                // Resource content is already verified and projected by Main. Native MCP
                // clients prefer structuredContent over content, so the raw receipt must
                // remain in history rather than shadowing the readable resource text.
                let resource_read = p.name == "skill_resource_read"
                    && self
                        .broker
                        .binding
                        .tools
                        .iter()
                        .any(|t| t.name == p.name && t.toolkit_id == "openbox.skill");
                let result = if resource_read {
                    json!({"content":data["content"],"isError":data["isError"]})
                } else {
                    json!({"content":data["content"],"isError":data["isError"],"structuredContent":data["receipt"]})
                };
                if p.reply.send(result).is_err() {
                    s.unknown = true;
                    return Err("outcome unknown".into());
                }
                if unknown {
                    s.unknown = true;
                }
            }
            _ => return Err("invalid update".into()),
        }
        Ok(json!({"ok":true}))
    }
    pub async fn decision(
        &self,
        chat: &str,
        run: &str,
        claim: &str,
        interaction: &str,
    ) -> Result<Value, String> {
        self.check(chat, run)?;
        let mut s = self.broker.inner.lock().await;
        if !s.active || s.unknown {
            return Err("stale interaction".into());
        }
        let p = s
            .pending
            .as_mut()
            .filter(|p| {
                p.alive.load(Ordering::Acquire)
                    && p.claim_id.as_deref() == Some(claim)
                    && p.interaction
                        .as_ref()
                        .is_some_and(|i| i["id"] == interaction)
            })
            .ok_or("stale interaction")?;
        let d = p.decision.take();
        if d.is_some() {
            p.interaction = None;
        }
        Ok(json!({"decision":d}))
    }
    pub async fn respond(
        &self,
        chat: &str,
        run: &str,
        interaction: &str,
        decision: &str,
    ) -> Result<Value, String> {
        self.check(chat, run)?;
        if !matches!(decision, "allow" | "deny") {
            return Err("invalid decision".into());
        }
        let mut s = self.broker.inner.lock().await;
        if !s.active || s.unknown {
            return Err("stale interaction".into());
        }
        let p = s
            .pending
            .as_mut()
            .filter(|p| {
                p.alive.load(Ordering::Acquire)
                    && p.interaction
                        .as_ref()
                        .is_some_and(|i| i["id"] == interaction)
                    && p.decision.is_none()
            })
            .ok_or("stale interaction")?;
        p.decision = Some(decision.into());
        let record = json!({"id":interaction,"tool":p.name,"arguments":p.interaction.as_ref().expect("checked")["arguments"],"decision":decision,"call_id":p.call_id,"receipt":null});
        s.history.push(record);
        Ok(json!({"ok":true}))
    }
    pub async fn poll(&self, chat: &str, run: &str) -> Result<Value, String> {
        self.check(chat, run)?;
        let s = self.broker.inner.lock().await;
        Ok(
            json!({"state":if s.unknown {"unknown"} else if s.pending.as_ref().is_some_and(|p|p.interaction.is_some() && p.decision.is_none()) {"approval"} else {"running"},"approval":s.pending.as_ref().and_then(|p|if p.decision.is_none(){p.interaction.clone()}else{None}),"approval_history":s.history,"tool_history":s.tool_history,"receipt":null}),
        )
    }
    pub async fn finish(&self) {
        let mut s = self.broker.inner.lock().await;
        s.active = false;
        if s.pending.take().is_some() {
            s.unknown = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding() -> ToolBinding {
        serde_json::from_value(json!({"schema":"openbox.tools.binding.v1","binding_id":"bind","revision":"sha256:abc","tools":[{"name":"search","description":"Search","inputSchema":{"type":"object"},"toolkit_id":"kit"}]})).unwrap()
    }
    fn headers(lab: &GenericToolLab) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("host", lab.broker.authority.parse().unwrap());
        h.insert(
            "authorization",
            format!("Bearer {}", lab.broker.token).parse().unwrap(),
        );
        h
    }
    async fn body(r: Response) -> Value {
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 131072).await.unwrap()).unwrap()
    }
    #[tokio::test]
    async fn sequential_claims_bind_decisions_and_results() {
        let lab = GenericToolLab::new("chat", "run", binding()).await.unwrap();
        let list = body(
            mcp(
                State(lab.broker.clone()),
                headers(&lab),
                Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
            )
            .await,
        )
        .await;
        assert_eq!(
            list["result"]["tools"],
            json!([{"name":"search","description":"Search","inputSchema":{"type":"object"}}])
        );
        for n in 0..2 {
            let broker = lab.broker.clone();
            let h = headers(&lab);
            let task = tokio::spawn(async move {
                mcp(State(broker),h,Json(json!({"jsonrpc":"2.0","id":n,"method":"tools/call","params":{"name":"search","arguments":{"q":n}}}))).await
            });
            let claim = loop {
                let v = lab.claim("chat", "run").await.unwrap();
                if !v["claim"].is_null() {
                    break v["claim"].clone();
                }
                tokio::task::yield_now().await;
            };
            assert!(lab.claim("chat", "run").await.unwrap()["claim"].is_null());
            let cid = claim["claim_id"].as_str().unwrap();
            let interaction = json!({"id":format!("approval-{n}"),"tool":"search","arguments":{"q":n},"interact_type":if n==0 {"code_diff"} else {"confirmation"},"interact_config":{"fixture":"exact"}});
            lab.update("chat", "run", cid, "interaction", interaction)
                .await
                .unwrap();
            let pending = lab.poll("chat", "run").await.unwrap();
            assert_eq!(
                pending["approval"]["interact_type"],
                if n == 0 { "code_diff" } else { "confirmation" }
            );
            assert_eq!(
                pending["approval"]["interact_config"],
                json!({"fixture":"exact"})
            );
            assert!(
                lab.respond("chat", "other", &format!("approval-{n}"), "allow")
                    .await
                    .is_err()
            );
            lab.respond("chat", "run", &format!("approval-{n}"), "allow")
                .await
                .unwrap();
            assert!(
                lab.respond("chat", "run", &format!("approval-{n}"), "allow")
                    .await
                    .is_err()
            );
            assert_eq!(
                lab.decision("chat", "run", cid, &format!("approval-{n}"))
                    .await
                    .unwrap()["decision"],
                "allow"
            );
            lab.update("chat","run",cid,"result",json!({"content":[{"type":"text","text":"done"}],"isError":false,"receipt":{"schema":"openbox.tool.receipt.v1","chat_id":"chat","operation_id":"run","call_id":claim["call_id"],"binding_id":"bind","descriptor_digest":"sha256:abc","toolkit_id":"kit","tool_name":"search","arguments_sha256":"a".repeat(64),"result_sha256":"b".repeat(64),"status":"completed","result":{"n":n}}})).await.unwrap();
            assert_eq!(
                body(task.await.unwrap()).await["result"]["structuredContent"]["result"]["n"],
                n
            );
            assert!(
                lab.update("chat", "run", cid, "result", json!({}))
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            lab.poll("chat", "run").await.unwrap()["approval_history"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    #[tokio::test]
    async fn resource_read_delivers_projected_content_and_keeps_receipt_in_history() {
        for (toolkit, name, is_error, omit_structured) in [
            ("openbox.skill", "skill_resource_read", false, true),
            ("openbox.skill", "skill_resource_read", true, true),
            ("openbox.skill", "skill_script_run", false, false),
            ("other", "skill_resource_read", false, false),
        ] {
            let binding: ToolBinding = serde_json::from_value(json!({
                "schema":"openbox.tools.binding.v1", "binding_id":"bind", "revision":"rev",
                "tools":[{"name":name,"description":"","inputSchema":{"type":"object"},"toolkit_id":toolkit}]
            })).unwrap();
            let lab = GenericToolLab::new("chat", "run", binding).await.unwrap();
            let broker = lab.broker.clone();
            let h = headers(&lab);
            let tool_name = name.to_owned();
            let task = tokio::spawn(async move {
                mcp(State(broker), h, Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool_name,"arguments":{}}}))).await
            });
            let claim = loop {
                let v = lab.claim("chat", "run").await.unwrap();
                if !v["claim"].is_null() {
                    break v["claim"].clone();
                }
                tokio::task::yield_now().await;
            };
            let receipt = json!({"schema":"openbox.tool.receipt.v1","chat_id":"chat","operation_id":"run","call_id":claim["call_id"],"binding_id":"bind","descriptor_digest":"rev","toolkit_id":toolkit,"tool_name":name,"arguments_sha256":"a".repeat(64),"result_sha256":"b".repeat(64),"status":if is_error {"failed"} else {"completed"},"result":{"base64":"cmF3"}});
            let content = json!([{"type":"text","text":if is_error {"resource denied"} else {"verified readable resource"}}]);
            lab.update(
                "chat",
                "run",
                claim["claim_id"].as_str().unwrap(),
                "result",
                json!({"content":content,"isError":is_error,"receipt":receipt}),
            )
            .await
            .unwrap();
            let response = body(task.await.unwrap()).await;
            assert_eq!(response["result"]["content"], content);
            assert_eq!(response["result"]["isError"], is_error);
            assert_eq!(
                response["result"].get("structuredContent").is_none(),
                omit_structured
            );
            if !omit_structured {
                assert_eq!(response["result"]["structuredContent"], receipt);
            }
            assert_eq!(
                lab.poll("chat", "run").await.unwrap()["tool_history"][0]["receipt"],
                receipt
            );
        }
    }
    #[tokio::test]
    async fn unapproved_call_is_recorded_without_fabricating_approval_and_unknown_fences() {
        let lab = GenericToolLab::new("chat", "run", binding()).await.unwrap();
        let broker = lab.broker.clone();
        let h = headers(&lab);
        let task = tokio::spawn(async move {
            mcp(State(broker),h,Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":{}}}))).await
        });
        let claim = loop {
            let v = lab.claim("chat", "run").await.unwrap();
            if !v["claim"].is_null() {
                break v["claim"].clone();
            }
            tokio::task::yield_now().await;
        };
        let receipt = json!({"schema":"openbox.tool.receipt.v1","chat_id":"chat","operation_id":"run","call_id":claim["call_id"],"binding_id":"bind","descriptor_digest":"sha256:abc","toolkit_id":"kit","tool_name":"search","arguments_sha256":"a".repeat(64),"result_sha256":"b".repeat(64),"status":"unknown","result":{}});
        lab.update(
            "chat",
            "run",
            claim["claim_id"].as_str().unwrap(),
            "result",
            json!({"content":[{"type":"text","text":"unknown"}],"isError":true,"receipt":receipt}),
        )
        .await
        .unwrap();
        let _ = task.await.unwrap();
        let snapshot = lab.poll("chat", "run").await.unwrap();
        assert_eq!(snapshot["state"], "unknown");
        assert_eq!(snapshot["approval_history"], json!([]));
        assert_eq!(snapshot["tool_history"].as_array().unwrap().len(), 1);
        assert!(lab.claim("chat", "run").await.is_err());
    }
    #[tokio::test]
    async fn finish_fences_pending_approval_and_claim() {
        let lab = GenericToolLab::new("chat", "run", binding()).await.unwrap();
        let broker = lab.broker.clone();
        let h = headers(&lab);
        let task = tokio::spawn(async move {
            mcp(State(broker), h, Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":{}}}))).await
        });
        let claim = loop {
            let v = lab.claim("chat", "run").await.unwrap();
            if !v["claim"].is_null() {
                break v["claim"].clone();
            }
            tokio::task::yield_now().await;
        };
        let cid = claim["claim_id"].as_str().unwrap();
        lab.update("chat", "run", cid, "interaction", json!({"id":"approval","tool":"search","arguments":{},"interact_type":"confirmation","interact_config":{}})).await.unwrap();
        lab.finish().await;
        assert!(
            lab.respond("chat", "run", "approval", "allow")
                .await
                .is_err()
        );
        assert!(lab.decision("chat", "run", cid, "approval").await.is_err());
        assert!(lab.claim("chat", "run").await.is_err());
        assert_eq!(lab.poll("chat", "run").await.unwrap()["state"], "unknown");
        let _ = task.await;
    }
    #[tokio::test]
    async fn dead_pending_cannot_accept_or_deliver_decision_before_cleanup() {
        let lab = GenericToolLab::new("chat", "run", binding()).await.unwrap();
        let broker = lab.broker.clone();
        let h = headers(&lab);
        let task = tokio::spawn(async move {
            mcp(State(broker),h,Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":{}}}))).await
        });
        let claim = loop {
            let v = lab.claim("chat", "run").await.unwrap();
            if !v["claim"].is_null() {
                break v["claim"].clone();
            }
            tokio::task::yield_now().await;
        };
        let cid = claim["claim_id"].as_str().unwrap();
        lab.update("chat","run",cid,"interaction",json!({"id":"approval","tool":"search","arguments":{},"interact_type":"confirmation","interact_config":{}})).await.unwrap();
        {
            let mut state = lab.broker.inner.lock().await;
            let p = state.pending.as_mut().unwrap();
            p.alive.store(false, Ordering::Release);
        }
        assert!(
            lab.respond("chat", "run", "approval", "deny")
                .await
                .is_err()
        );
        {
            let mut state = lab.broker.inner.lock().await;
            state.pending.as_mut().unwrap().decision = Some("allow".into());
        }
        assert!(lab.decision("chat", "run", cid, "approval").await.is_err());
        task.abort();
    }
    #[tokio::test]
    async fn invalid_binding_names_and_stale_claims_are_rejected() {
        let mut invalid = serde_json::to_value(binding()).unwrap();
        invalid["extra"] = json!(true);
        assert!(serde_json::from_value::<ToolBinding>(invalid).is_err());
        let lab = GenericToolLab::new("chat", "run", binding()).await.unwrap();
        let denied=body(mcp(State(lab.broker.clone()),headers(&lab),Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"other","arguments":{}}}))).await).await;
        assert_eq!(denied["error"]["code"], -32602);
        assert!(
            lab.update("chat", "run", "stale", "result", json!({}))
                .await
                .is_err()
        );
        lab.finish().await;
        assert!(lab.claim("chat", "run").await.is_err());
    }
}

#[cfg(test)]
mod binding_version_tests {
    use super::*;
    #[test]
    fn scoped_binding_is_closed_and_requires_versioned_digest() {
        let base = json!({"schema":"openbox.tools.binding.v2","binding_id":"bind","revision":"rev","scope_digest":"a".repeat(64),"tools":[{"name":"read","description":"read","inputSchema":{"type":"object"},"toolkit_id":"core"}]});
        let good: ToolBinding = serde_json::from_value(base.clone()).unwrap();
        assert!(good.valid());
        for (field, value) in [
            ("schema", json!("openbox.tools.binding.v3")),
            ("scope_digest", json!("x".repeat(64))),
            ("scope_digest", json!(null)),
        ] {
            let mut bad = base.clone();
            bad[field] = value;
            let parsed: ToolBinding = serde_json::from_value(bad).unwrap();
            assert!(!parsed.valid());
        }
        let mut extra = base.clone();
        extra["extra"] = json!(true);
        assert!(serde_json::from_value::<ToolBinding>(extra).is_err());
        let mut legacy = base;
        legacy["schema"] = json!("openbox.tools.binding.v1");
        assert!(
            !serde_json::from_value::<ToolBinding>(legacy)
                .unwrap()
                .valid()
        );
    }
}
