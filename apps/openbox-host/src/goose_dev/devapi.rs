//! The frozen dev Host API (S0 §4.3, `openbox.goose_dev.*.v1`), chat path.
//!
//! Host mode `--dev-goose <config.json>`. Nothing here is mounted in any other
//! Host mode. One dev profile and one binding generation per Host process: the
//! Host confirms the previous generation's children are gone (or `unknown`),
//! recovers the invocation journal (open calls become `unknown`, nothing is
//! re-dispatched), verifies and starts the tool workers, the invocation core and
//! the gateway, and starts Goose on the first `start`.
//!
//! Routes (bearer dev-API token from the bootstrap line, exact `Host`, no `Origin`):
//! `POST /v1/dev/goose/{capabilities,start,poll,respond,cancel}`. Poll never
//! dispatches; a run in `outcome_unknown` is never re-sent; `cancel` is the only
//! stop request.

use super::adapter::{
    DISPATCH_NONE, GOOSE_BINARY_SHA256, GOOSE_COMMIT, GOOSE_VERSION, Goose, GooseSpec, Pairing,
    ProviderSpec, Refusal,
};
use super::canon::random_id;
use super::core::{Core, CoreConfig, Decision, Policy, Respond, Route, recover};
use super::env::read_record;
use super::gateway::Gateway;
use super::probe::{confirm_previous_children, read_start_time, start_time};
use super::projection::{
    OutputRow, Projection, ProjectionInput, SYSTEM_PROMPT_KEY, project, render_output,
};
use super::worker::{Worker, WorkerSpec};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex;

pub const REFUSAL_CODES: &[&str] = &[
    "dev_profile_required",
    "goose_unavailable",
    "goose_digest_mismatch",
    "environment_changed",
    "provider_not_allowlisted",
    "goose_command_prefix",
    "developer_absent",
    "extensions_equal_gateway",
    "tools_all_gateway",
    "config_matches_generated",
    "mode_is_approve",
    "provider_allowlisted",
    "no_system_config",
    "no_custom_providers",
    "no_plugins",
    "no_skills",
    "no_slash_commands",
    "budget_effective",
    "permission_store_empty",
    "real_provider_not_authorized",
    "run_busy",
    "template_syntax_unsupported",
];

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct EnvConfig {
    record: PathBuf,
    dir: PathBuf,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ProviderConfig {
    name: String,
    model: String,
    host: String,
    #[serde(default)]
    base_path: Option<String>,
    api_key: String,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct DevConfig {
    profile_id: String,
    profile_root: PathBuf,
    goose_binary: PathBuf,
    workspace_root: PathBuf,
    environments: Vec<EnvConfig>,
    policy_revision: String,
    needs_approval: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    approval_ttl_ms: u64,
    cancel_grace_ms: u64,
    provider: ProviderConfig,
    max_tokens: Option<u64>,
    context_limit: Option<u64>,
}

struct Run {
    session_id: String,
    run_id: String,
    request_id: String,
    attempt_id: String,
    status: String,
    refusal: Option<Refusal>,
    /// Every invocation is attributed to exactly one run: the gateway records
    /// this key as the caller of each call made while the run is active.
    caller_key: String,
    text_offset: usize,
    user_text: String,
    output: Option<String>,
    projection_sha256: Option<String>,
    /// The Goose session and process chosen for this run's prompt, fixed when
    /// it starts running: a later run that replaces the Goose process (other
    /// budgets) never changes what this run reports.
    goose_candidate: Option<(String, u32, u64)>,
    /// Whether the prompt actually reached Goose (adapter DISPATCH_*). The
    /// run reports its Goose identity only once a prompt was (or may have
    /// been) written; a run whose prompt was never written is `not_started`.
    dispatched: Arc<AtomicU8>,
    /// Builder runs: the saved End mapping that builds the run output.
    output_plan: Option<Vec<OutputRow>>,
    /// Stop latch for this run/attempt. Set by Stop before it awaits anything;
    /// checked after Goose startup, before the gateway caller is installed, and
    /// (by the adapter) before the preflight and under the stdin lock right
    /// before `session/prompt` is written.
    stop: Arc<AtomicBool>,
}

enum Job {
    Chat(String),
    Builder(Box<Projection>),
}

struct Dev {
    cfg: DevConfig,
    generation: u64,
    core: Arc<Core>,
    gateway: Gateway,
    pairing: Arc<Pairing>,
    workers: Vec<Arc<Worker>>,
    goose: Mutex<Option<Arc<Goose>>>,
    /// A refused Goose start is final for this generation; later runs get the
    /// same refusal instead of a second start attempt.
    goose_refusal: std::sync::Mutex<Option<Refusal>>,
    runs: std::sync::Mutex<HashMap<String, Run>>,
    active: std::sync::Mutex<Option<String>>,
    goose_session_owner: std::sync::Mutex<Option<String>>,
    /// "chat" or "builder": the kind of the Goose session currently open.
    session_kind: std::sync::Mutex<&'static str>,
    /// What the Host observed for each Goose process instance of this
    /// generation (keyed by instance, not pid, so a recycled pid never takes
    /// over an earlier instance's observation), and which instance is current.
    goose_states: std::sync::Mutex<GooseObservations>,
    /// Goose processes replaced in this generation because a run needed other
    /// process-wide budgets.
    goose_restarts: std::sync::atomic::AtomicU64,
    /// Replaced Goose processes whose exit was not confirmed (kept in the
    /// children record until a later start confirms them gone).
    unconfirmed_goose: std::sync::Mutex<Vec<Value>>,
    /// (GOOSE_MAX_TOKENS, GOOSE_CONTEXT_LIMIT) the Goose process was started
    /// with; these are process-wide, so a run needing others is refused.
    process_budget: std::sync::Mutex<Option<(Option<u64>, Option<u64>)>>,
    children_path: PathBuf,
    token: String,
    authority: String,
}

fn authorized(h: &HeaderMap, d: &Dev) -> bool {
    let auth = format!("Bearer {}", d.token);
    h.get_all("host").iter().count() == 1
        && h.get("host").and_then(|v| v.to_str().ok()) == Some(&d.authority)
        && !h.contains_key("origin")
        && h.get_all("authorization").iter().count() == 1
        && h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&auth)
}

fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

impl Dev {
    /// A Goose process's state as observed by this Host: `running` only while
    /// it is the live process and not being stopped; `unknown` while a stop is
    /// in progress or when the stop did not observe an exit.
    fn goose_state(&self, instance: u64) -> &'static str {
        self.goose_states
            .lock()
            .expect("states")
            .state(instance, &read_start_time)
    }

    fn record_children(&self, goose: Option<&Goose>) {
        let mut children: Vec<Value> = self
            .workers
            .iter()
            .map(|w| {
                json!({"role":"worker","environment_id":w.environment_id,"pid":w.pid,"pgid":w.pid,
                       "start_time":start_time(w.pid),"generation":self.generation})
            })
            .collect();
        if let Some(g) = goose {
            children.push(
                json!({"role":"goose","pid":g.pid,"pgid":g.pid,"start_time":start_time(g.pid),
                                 "generation":self.generation,"binary_sha256":GOOSE_BINARY_SHA256}),
            );
        }
        // Replaced Goose processes whose exit was not confirmed stay recorded,
        // so the next Host start finds and stops them.
        let unconfirmed = self.unconfirmed_goose.lock().expect("unconfirmed").clone();
        let children = children_record(children, &unconfirmed);
        let _ = std::fs::write(
            &self.children_path,
            serde_json::to_vec_pretty(&children).unwrap_or_default(),
        );
    }

    fn capabilities(&self) -> Value {
        json!({
            "schema": "openbox.goose_dev.capabilities.v1",
            "contract": "goose-dev-v1",
            "dev_profile_id": self.cfg.profile_id,
            "goose": {"version": GOOSE_VERSION, "commit": GOOSE_COMMIT, "binary_sha256": GOOSE_BINARY_SHA256,
                      "verified": std::fs::read(&self.cfg.goose_binary).map(|b| super::canon::sha256_hex(&b) == GOOSE_BINARY_SHA256).unwrap_or(false)},
            "host": {"version": env!("CARGO_PKG_VERSION"), "commit": option_env!("OPENBOX_HOST_COMMIT").unwrap_or("unknown"),
                     "binary_sha256": std::env::current_exe().ok().and_then(|p| std::fs::read(p).ok()).map(|b| super::canon::sha256_hex(&b)).unwrap_or_default()},
            "environments": self.workers.iter().map(|w| json!({"environment_id": w.environment_id, "revision": w.env_rev})).collect::<Vec<_>>(),
            "matrix": {"chat": true, "builder_single_agent": true},
            "real_provider": false,
            "refusal_codes": REFUSAL_CODES,
        })
    }

    async fn snapshot(&self, run_id: &str) -> Option<Value> {
        // Goose startup holds the slot; a poll during startup must not wait for it.
        let goose = self.goose.try_lock().ok().and_then(|g| g.clone());
        let runs = self.runs.lock().expect("runs");
        let r = runs.get(run_id)?;
        let records = self.core.records();
        let mine: Vec<_> = records
            .iter()
            .filter(|x| x.caller.id == r.caller_key)
            .cloned()
            .collect();
        let pending = mine
            .iter()
            .find(|x| x.approval.as_ref().is_some_and(|a| a.decision == "pending"))
            .map(|x| {
                let a = x.approval.as_ref().expect("approval");
                json!({"kind":"tool_approval","interaction_id":a.approval_id,"invocation_id":x.invocation_id,
                       "tool":x.tool,"environment_id":x.environment_id,
                       "arguments": self.core.arguments(&x.invocation_id).unwrap_or(json!({})),
                       "arguments_sha256":x.arguments_sha256,"expires_at":a.expires_at})
            });
        let status = if r.status == "running" && pending.is_some() {
            "waiting".to_owned()
        } else {
            r.status.clone()
        };
        let mut messages = vec![json!({"role":"user","text":r.user_text})];
        if let Some(o) = &r.output {
            messages.push(json!({"role":"assistant","text":o}));
        }
        Some(json!({
            "schema": "openbox.goose_dev.run.v1",
            "profile_id": self.cfg.profile_id,
            "session_id": r.session_id, "run_id": r.run_id, "request_id": r.request_id, "attempt_id": r.attempt_id,
            "status": status,
            "refusal": r.refusal.as_ref().map(|f| json!({"code": f.code, "detail": f.detail})),
            "pending": pending,
            "invocations": mine,
            "messages": messages,
            "goose": run_goose_view(
                r.goose_candidate.as_ref(),
                r.dispatched.load(Ordering::SeqCst),
                &r.status,
                goose.as_ref().map(|g| {
                    let instance = self.goose_states.lock().expect("states").current.unwrap_or(0);
                    (g.session_id(), g.pid, instance)
                }),
                &|instance| self.goose_state(instance),
            ),
            "projection_sha256": r.projection_sha256,
            "output": if r.status == "completed" {
                r.output.as_ref().map(|o| match &r.output_plan {
                    Some(plan) => render_output(plan, o),
                    None => json!({"message": o}),
                })
            } else { None },
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatBody {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    schema: String,
    profile_id: String,
    session_id: String,
    run_id: String,
    request_id: String,
    workspace_root: String,
    #[serde(default)]
    chat: Option<ChatBody>,
    #[serde(default)]
    builder: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuilderBody {
    resource_id: String,
    #[allow(dead_code)]
    edit_token: String,
    definition_digest: String,
    document: Value,
    engine_binding: Value,
    inputs: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRef {
    profile_id: String,
    session_id: String,
    run_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RespondBody {
    schema: String,
    profile_id: String,
    session_id: String,
    run_id: String,
    attempt_id: String,
    interaction_id: String,
    arguments_sha256: String,
    decision: String,
}

fn bad(code: StatusCode, refused: &str) -> Response {
    (code, Json(json!({"refused": refused}))).into_response()
}

macro_rules! guard {
    ($d:expr, $h:expr, $raw:expr, $ty:ty) => {{
        if !authorized(&$h, &$d) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        match serde_json::from_slice::<$ty>(&$raw) {
            Ok(b) => b,
            Err(_) => return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
        }
    }};
}

async fn capabilities(State(d): State<Arc<Dev>>, h: HeaderMap, raw: axum::body::Bytes) -> Response {
    let _: Value = guard!(d, h, raw, Value);
    Json(d.capabilities()).into_response()
}

async fn start(State(d): State<Arc<Dev>>, h: HeaderMap, raw: axum::body::Bytes) -> Response {
    let b: StartBody = guard!(d, h, raw, StartBody);
    if b.schema != "openbox.goose_dev.start.v1"
        || ![&b.session_id, &b.run_id, &b.request_id]
            .iter()
            .all(|s| id_ok(s))
    {
        return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
    }
    let refuse_now = |code: &str, detail: &str| -> Option<Refusal> {
        Some(Refusal {
            code: code.into(),
            detail: detail.into(),
        })
    };
    let mut refusal = None;
    if b.profile_id != d.cfg.profile_id {
        refusal = refuse_now(
            "dev_profile_required",
            "profile is not this Host's dev profile",
        );
    } else if b.workspace_root != d.cfg.workspace_root.to_string_lossy() {
        refusal = refuse_now(
            "dev_profile_required",
            "workspace is not the declared dev workspace",
        );
    }
    if b.builder.is_some() == b.chat.is_some() {
        return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
    }
    let mut projection: Option<Projection> = None;
    if let (None, Some(builder)) = (&refusal, &b.builder) {
        let Ok(bb) = serde_json::from_value::<BuilderBody>(builder.clone()) else {
            return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
        };
        // Gateway tools as (PuPu toolkit ID, tool). The retained Python tools are
        // Unchain CoreToolkit methods, which PuPu lists under toolkit `core`;
        // OpenBox's Rust tools have no PuPu toolkit yet (S4) and use their own ID.
        let tools: Vec<(String, String)> = d
            .core
            .tool_environments()
            .into_iter()
            .map(|(env, t)| (toolkit_for_environment(&env), t))
            .collect();
        match project(&ProjectionInput {
            resource_id: &bb.resource_id,
            definition_digest: &bb.definition_digest,
            document: &bb.document,
            engine_binding: Some(&bb.engine_binding),
            inputs: &bb.inputs,
            gateway_tools: &tools,
            gateway_url: &d.gateway.endpoint,
            gateway_authorization: &format!("Bearer {}", d.gateway.token()),
        }) {
            Ok(p) => projection = Some(p),
            Err(r) => refusal = Some(r),
        }
    }
    {
        let runs = d.runs.lock().expect("runs");
        if runs.contains_key(&b.run_id) {
            return bad(StatusCode::CONFLICT, "run_exists");
        }
    }
    let attempt_id = random_id().unwrap_or_default();
    let text = match (&b.chat, &projection) {
        (Some(c), _) => c.text.clone(),
        (None, Some(p)) => p.task.clone(),
        _ => String::new(),
    };
    if refusal.is_none() {
        let mut active = d.active.lock().expect("active");
        if active.is_some() {
            refusal = refuse_now("run_busy", "another run is active in this dev profile");
        } else {
            let mut owner = d.goose_session_owner.lock().expect("owner");
            match owner.as_ref() {
                Some(s) if s != &b.session_id => {
                    refusal = refuse_now(
                        "run_busy",
                        "this Host generation serves another dev session",
                    )
                }
                _ => {
                    *owner = Some(b.session_id.clone());
                    *active = Some(b.run_id.clone());
                }
            }
        }
    }
    let caller_key = format!("{}/{}/{}", b.session_id, b.run_id, attempt_id);
    d.runs.lock().expect("runs").insert(
        b.run_id.clone(),
        Run {
            session_id: b.session_id.clone(),
            run_id: b.run_id.clone(),
            request_id: b.request_id.clone(),
            attempt_id,
            status: if refusal.is_some() {
                "refused".into()
            } else {
                "starting".into()
            },
            refusal: refusal.clone(),
            caller_key,
            text_offset: 0,
            user_text: text.clone(),
            output: None,
            projection_sha256: projection.as_ref().map(|p| p.projection_sha256.clone()),
            output_plan: projection.as_ref().map(|p| p.output_plan.clone()),
            goose_candidate: None,
            dispatched: Arc::new(AtomicU8::new(DISPATCH_NONE)),
            stop: Arc::new(AtomicBool::new(false)),
        },
    );
    if refusal.is_none() {
        let dev = d.clone();
        let run_id = b.run_id.clone();
        let job = match projection {
            Some(p) => Job::Builder(Box::new(p)),
            None => Job::Chat(text),
        };
        tokio::spawn(async move { drive(dev, run_id, job).await });
    }
    Json(d.snapshot(&b.run_id).await).into_response()
}

async fn ensure_goose(d: &Arc<Dev>, budget: Option<(u64, u64)>) -> Result<Arc<Goose>, Refusal> {
    let mut slot = d.goose.lock().await;
    let wanted = match budget {
        Some((t, c)) => (Some(t), Some(c)),
        None => (d.cfg.max_tokens, d.cfg.context_limit),
    };
    // The budget is process-wide (GOOSE_MAX_TOKENS, GOOSE_CONTEXT_LIMIT): a run
    // never reuses a Goose process started with other budgets. The dev profile
    // admits one run at a time and this is that run, so nothing else is using
    // the process: it is stopped (exit observed) and a new one is started with
    // the wanted budgets below. Its Goose sessions (chat history) do not carry
    // over. If the old process's exit cannot be confirmed, the run is refused
    // and no second process is started.
    // Also replaced: a process that can no longer be used (its output reader
    // stopped, or it is gone), so a run never waits on it.
    let unusable = slot.as_ref().is_some_and(|g| !g.usable());
    if slot.is_some() && (unusable || *d.process_budget.lock().expect("budget") != Some(wanted)) {
        let old = slot.take().expect("slot");
        // Identify it (pid + start time) before stopping it.
        let old_record = json!({"role":"goose","pid":old.pid,"pgid":old.pid,"start_time":start_time(old.pid),
                                "generation":d.generation,"binary_sha256":GOOSE_BINARY_SHA256});
        let old_instance = d.goose_states.lock().expect("states").current;
        d.goose_states
            .lock()
            .expect("states")
            .set(old_instance, "stopping");
        let exit = old.stop().await;
        d.goose_states.lock().expect("states").set(
            old_instance,
            if exit == "exited" {
                "exited"
            } else {
                "unknown"
            },
        );
        let refused = after_replaced_stop(
            exit,
            old_record,
            &mut d.unconfirmed_goose.lock().expect("unconfirmed"),
        );
        d.record_children(None);
        d.goose_restarts.fetch_add(1, Ordering::SeqCst);
        if let Some(r) = refused {
            *d.goose_refusal.lock().expect("refusal") = Some(r.clone());
            return Err(r);
        }
        // The new process opens a chat session with every gateway tool.
        d.gateway.restrict(None);
        *d.session_kind.lock().expect("kind") = "chat";
    }
    if let Some(r) = d.goose_refusal.lock().expect("refusal").clone() {
        return Err(r);
    }
    if let Some(g) = slot.as_ref() {
        if g.alive() {
            return Ok(g.clone());
        }
        return Err(Refusal {
            code: "goose_unavailable".into(),
            detail: "Goose exited; a new Host generation is needed".into(),
        });
    }
    // Test-only barrier (debug builds): hold Goose startup with the slot held.
    super::adapter::test_hold("startup").await;
    let p = &d.cfg.provider;
    let spec = GooseSpec {
        binary: d.cfg.goose_binary.clone(),
        generation_root: d.cfg.profile_root.join("goose").join(goose_dir_name(
            d.generation,
            d.goose_restarts.load(Ordering::SeqCst),
        )),
        provider: ProviderSpec {
            name: p.name.clone(),
            model: p.model.clone(),
            host: p.host.clone(),
            base_path: p.base_path.clone(),
            api_key: p.api_key.clone(),
        },
        max_tokens: wanted.0,
        context_limit: wanted.1,
        // This slice is offline only: there is no configuration that reaches a
        // real provider (D3 is not authorized). The adapter accepts only a
        // loopback provider host and runs Goose network-sandboxed.
        offline: true,
        gateway_url: d.gateway.endpoint.clone(),
        gateway_authorization: format!("Bearer {}", d.gateway.token()),
        gateway_tools: d
            .core
            .tools()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect(),
        stderr_log: d.cfg.profile_root.join(format!(
            "goose-{}.stderr.log",
            goose_dir_name(d.generation, d.goose_restarts.load(Ordering::SeqCst))
        )),
    };
    let g = match Goose::start(spec, d.pairing.clone()).await {
        Ok(g) => g,
        Err(r) => {
            *d.goose_refusal.lock().expect("refusal") = Some(r.clone());
            return Err(r);
        }
    };
    d.record_children(Some(&g));
    d.goose_states
        .lock()
        .expect("states")
        .start(g.pid, start_time(g.pid));
    *d.process_budget.lock().expect("budget") = Some(wanted);
    *slot = Some(g.clone());
    Ok(g)
}

/// What a new Host generation keeps from `confirm_previous_children`: the
/// original records (pid, pgid, start time) of every previous child whose
/// disappearance was not confirmed, carried into this generation's children
/// record; and, while any is unresolved, a refusal that keeps this generation
/// from starting a Goose process. An unreadable previous record cannot be
/// carried entry by entry, so the file is kept beside the new one
/// (`children.json.unresolved`) and Goose is refused too.
fn recovery_state(
    path: &std::path::Path,
    previous: &[Value],
) -> std::io::Result<(Vec<Value>, Option<Refusal>)> {
    let kept = path.with_extension("json.unresolved");
    let mut carried = vec![];
    // A record set aside earlier stays unresolved until someone removes it.
    let mut unreadable = kept.exists();
    let mut unreadable_now = false;
    for p in previous {
        if p["termination"] != "unknown" {
            continue;
        }
        if p["previous"].is_object() {
            carried.push(p["previous"].clone());
        } else {
            unreadable = true;
            unreadable_now = true;
        }
    }
    if unreadable_now && path.exists() {
        // The original is about to be overwritten: keeping its copy must
        // succeed, or this Host does not start, and says why and what to do.
        std::fs::copy(path, &kept).map_err(|e| {
            std::io::Error::other(format!(
                "cannot keep a copy of the unreadable children record {} as {} ({e}). Manual step: \
                 confirm that no OpenBox Goose or worker process of this dev profile is still \
                 running, then move {} away; the Host starts again after that.",
                path.display(),
                kept.display(),
                path.display()
            ))
        })?;
    }
    let refusal = (!carried.is_empty() || unreadable).then(|| {
        let mut detail = String::new();
        if !carried.is_empty() {
            let pids: Vec<String> = carried.iter().map(|c| c["pid"].to_string()).collect();
            detail.push_str(&format!(
                "process(es) {} of an earlier Host generation are not confirmed gone; the next Host \
                 start tries again. Manual step if that keeps failing: stop those processes, then \
                 restart PuPu.",
                pids.join(", ")
            ));
        }
        if unreadable {
            if !detail.is_empty() {
                detail.push(' ');
            }
            detail.push_str(&format!(
                "The previous children record could not be read and was kept as {}. Manual step: \
                 confirm that no OpenBox Goose or worker process of this dev profile is still \
                 running, then delete {}; Goose dev runs are refused until then.",
                kept.display(),
                kept.display()
            ));
        }
        Refusal {
            code: "goose_unavailable".into(),
            detail,
        }
    });
    Ok((carried, refusal))
}

/// The `goose` block of a run snapshot. A run reports its Goose session and
/// process only once its prompt was written (or may have been: a failed
/// partial write); a run still starting reports the process it will use; any
/// other run (refused, or stopped before its prompt) is `not_started`. The
/// process state is always what the Host observed (`state`).
fn run_goose_view(
    candidate: Option<&(String, u32, u64)>,
    dispatched: u8,
    status: &str,
    current: Option<(String, u32, u64)>,
    state: &dyn Fn(u64) -> &'static str,
) -> Value {
    let view = |sid: &str, pid: u32, instance: u64| json!({"session_id": sid, "pid": pid, "process_group": pid, "process_state": state(instance)});
    match (candidate, current) {
        (Some((sid, pid, inst)), _) if dispatched != DISPATCH_NONE => view(sid, *pid, *inst),
        (None, Some((sid, pid, inst))) if status == "starting" => view(&sid, pid, inst),
        _ => {
            json!({"session_id": null, "pid": null, "process_group": null, "process_state": "not_started"})
        }
    }
}

/// How long the Host waits to hand Goose a `session/cancel` while retiring
/// or shutting down; the stop that follows does not depend on it.
const CANCEL_WRITE_LIMIT: Duration = Duration::from_secs(5);

/// Retire the current Goose process after a run whose outcome is unknown:
/// cancel its turn, stop it (exit observed), and leave the slot empty so the
/// next run starts a new process in its own directory. If the exit is not
/// observed it stays in the children record and further runs are refused
/// (goose_unavailable) instead of reusing or doubling it.
async fn retire_goose(d: &Arc<Dev>, caller_key: Option<&str>) {
    // Close the tool entry first: from here no late tool call of the old turn
    // is admitted (the gateway refuses calls with no active caller), and every
    // call it already admitted is cancelled (a pending approval can no longer
    // be answered into a dispatch), before anything below awaits.
    d.gateway.set_caller(None);
    if let Some(key) = caller_key {
        cancel_caller_invocations(&d.core, key);
    }
    let mut slot = d.goose.lock().await;
    let Some(g) = slot.take() else { return };
    let instance = d.goose_states.lock().expect("states").current;
    d.goose_states
        .lock()
        .expect("states")
        .set(instance, "stopping");
    let record = json!({"role":"goose","pid":g.pid,"pgid":g.pid,"start_time":start_time(g.pid),
                        "generation":d.generation,"binary_sha256":GOOSE_BINARY_SHA256});
    // Bounded: a Goose that never takes the cancel cannot hold the retirement.
    let _ = tokio::time::timeout(CANCEL_WRITE_LIMIT, g.cancel()).await;
    let exit = g.stop().await;
    d.goose_states.lock().expect("states").set(
        instance,
        if exit == "exited" {
            "exited"
        } else {
            "unknown"
        },
    );
    let refused = after_replaced_stop(
        exit,
        record,
        &mut d.unconfirmed_goose.lock().expect("unconfirmed"),
    );
    d.record_children(None);
    d.goose_restarts.fetch_add(1, Ordering::SeqCst);
    d.gateway.restrict(None);
    *d.session_kind.lock().expect("kind") = "chat";
    if let Some(mut r) = refused {
        r.detail = format!(
            "{}; the Goose process of a run with an unknown outcome did not confirm its exit",
            r.detail
        );
        *d.goose_refusal.lock().expect("refusal") = Some(r);
    }
}

/// Cancel every not-yet-finished invocation attributed to `caller_key` (one
/// run/attempt). Pending approvals are cancelled and their answers refused;
/// nothing new is dispatched for them. Returns how many were cancelled.
pub(crate) fn cancel_caller_invocations(core: &Core, caller_key: &str) -> usize {
    core.records()
        .into_iter()
        .filter(|r| r.caller.id == caller_key && r.outcome.is_none())
        .filter(|r| core.cancel(&r.invocation_id))
        .count()
}

/// The terminal status of a run from its prompt's result and what happened to
/// the prompt itself. A refusal before the prompt is `refused`; Goose's own
/// answer decides when there is one (a stop reason, or Goose's JSON-RPC error
/// = `failed`); a transport failure (write failed part-way, no reply, Goose
/// gone) is `outcome_unknown` whenever the prompt was or may have been
/// written, never `failed`, so nobody takes it as safe to retry. Only a
/// prompt proven not written can fail plainly.
fn settle_prompt(
    result: Result<Value, Refusal>,
    dispatched: u8,
) -> (&'static str, Option<Refusal>) {
    let v = match result {
        Err(r) => return ("refused", Some(r)),
        Ok(v) => v,
    };
    let status = match v["result"]["stopReason"].as_str() {
        Some("end_turn") | Some("max_tokens") | Some("max_turn_requests") => "completed",
        Some("cancelled") => "cancelled",
        Some(_) => "failed",
        None if v["openbox_transport_error"] == true => {
            if dispatched == DISPATCH_NONE {
                "failed"
            } else {
                "outcome_unknown"
            }
        }
        // Goose answered the request with its own error.
        None if v["error"].is_object() => "failed",
        None => "outcome_unknown",
    };
    (status, None)
}

/// What the Host observed for each Goose process instance it started.
/// Instances are numbered by this Host (never reused); each keeps the pid and
/// the start time read when it started, so a later process that receives the
/// same pid is a different instance and never changes this one's state.
#[derive(Default)]
struct GooseObservations {
    next: u64,
    current: Option<u64>,
    by_instance: HashMap<u64, (u32, Option<String>, &'static str)>,
}

impl GooseObservations {
    /// A new Goose process started: a new instance, now current and running.
    fn start(&mut self, pid: u32, started: Option<String>) -> u64 {
        self.next += 1;
        self.by_instance
            .insert(self.next, (pid, started, "running"));
        self.current = Some(self.next);
        self.next
    }

    /// Record an observation (stopping, exited, unknown) for an instance.
    fn set(&mut self, instance: Option<u64>, state: &'static str) {
        if let Some(entry) = instance.and_then(|i| self.by_instance.get_mut(&i)) {
            entry.2 = state;
        }
        if matches!(state, "exited" | "unknown") && self.current == instance {
            self.current = None;
        }
    }

    /// The reported state of an instance. `start_time_of` reads a pid's
    /// current start time (`Ok(None)`: no such process; `Err`: could not
    /// tell). A running instance is alive only while its own pid still has
    /// the start time recorded for it; if either start time cannot be read,
    /// its state is `unknown`, never `exited`.
    fn state(
        &self,
        instance: u64,
        start_time_of: &dyn Fn(u32) -> Result<Option<String>, ()>,
    ) -> &'static str {
        match self.by_instance.get(&instance) {
            None => "unknown",
            Some((_, _, observed)) if *observed != "running" => {
                observed_goose_state(Some(*observed), false)
            }
            Some((pid, started, _)) => match (started, start_time_of(*pid)) {
                (Some(rec), Ok(Some(now))) if *rec == now => "running",
                (Some(_), Ok(_)) => "exited",
                _ => "unknown",
            },
        }
    }
}

/// The reported state of a run's Goose process from what the Host observed
/// (`None`: never recorded) and whether the pid still exists.
fn observed_goose_state(observed: Option<&'static str>, alive: bool) -> &'static str {
    match observed {
        Some("running") if alive => "running",
        // Live per the Host but gone: it ended on its own (no stop was sent).
        Some("running") => "exited",
        Some("exited") => "exited",
        // A stop is in progress, or the stop did not observe the exit.
        _ => "unknown",
    }
}

/// After stopping a Goose process being replaced: an exit that was not
/// observed keeps the process (`old_record`: pid, start time) among the
/// unconfirmed ones, and the replacement is refused; an observed exit lets the
/// replacement go ahead.
fn after_replaced_stop(
    exit: &str,
    old_record: Value,
    unconfirmed: &mut Vec<Value>,
) -> Option<Refusal> {
    if exit == "exited" {
        return None;
    }
    unconfirmed.push(old_record);
    Some(Refusal {
        code: "goose_unavailable".into(),
        detail: format!("replacing Goose for other budgets: previous process exit {exit}"),
    })
}

/// The children record written at Host shutdown: every child whose exit was
/// not observed (stopped now with another result, or a replaced Goose that
/// never confirmed its exit) stays, so the next Host start finds and stops it;
/// children whose exit was observed are dropped. Returns what was written.
fn write_shutdown_children(
    path: &std::path::Path,
    stopped: &[(Value, &str)],
    unconfirmed: &[Value],
) -> std::io::Result<Vec<Value>> {
    let kept: Vec<Value> = stopped
        .iter()
        .filter(|(_, exit)| *exit != "exited")
        .map(|(record, _)| record.clone())
        .collect();
    let kept = children_record(kept, unconfirmed);
    std::fs::write(path, serde_json::to_vec_pretty(&kept).unwrap_or_default())?;
    Ok(kept)
}

/// The children record: the current workers and Goose, plus every replaced
/// Goose whose exit was not confirmed (so the next Host start finds them).
fn children_record(mut current: Vec<Value>, unconfirmed: &[Value]) -> Vec<Value> {
    current.extend(unconfirmed.iter().cloned());
    current
}

/// `g<generation>` for the generation's first Goose process, then
/// `g<generation>-p<n>` for the n-th replacement (other budgets).
fn goose_dir_name(generation: u64, restarts: u64) -> String {
    if restarts == 0 {
        format!("g{generation}")
    } else {
        format!("g{generation}-p{restarts}")
    }
}

fn set_run<F: FnOnce(&mut Run)>(d: &Dev, run_id: &str, f: F) {
    if let Some(r) = d.runs.lock().expect("runs").get_mut(run_id) {
        f(r);
    }
}

async fn drive(d: Arc<Dev>, run_id: String, job: Job) {
    let finish = |d: &Dev, status: &str, refusal: Option<Refusal>| {
        set_run(d, &run_id, |r| {
            r.status = status.into();
            r.refusal = refusal;
        });
        // The tool restriction stays until the next session is opened: a
        // Builder session stays open after its run, so lifting it here would
        // widen what that session could reach.
        d.gateway.set_caller(None);
        *d.active.lock().expect("active") = None;
    };
    let stop = d
        .runs
        .lock()
        .expect("runs")
        .get(&run_id)
        .map(|r| r.stop.clone())
        .expect("run");
    let budget = match &job {
        Job::Builder(p) => Some((p.max_tokens, p.context_limit)),
        Job::Chat(_) => None,
    };
    let goose = match ensure_goose(&d, budget).await {
        Ok(g) => g,
        Err(r) => return finish(&d, "refused", Some(r)),
    };
    // Stop during startup: no session use, no caller, no prompt.
    if stop.load(Ordering::SeqCst) {
        return finish(&d, "cancelled", None);
    }
    let text = match job {
        Job::Chat(text) => {
            let kind = *d.session_kind.lock().expect("kind");
            if kind != "chat" {
                // The Builder session is being replaced: the new chat session must
                // list every gateway tool, so the restriction is lifted first. No run
                // is active, so the old session cannot act in between.
                d.gateway.restrict(None);
                if let Err(r) = goose.open_chat_session().await {
                    return finish(&d, "refused", Some(r));
                }
                *d.session_kind.lock().expect("kind") = "chat";
            }
            text
        }
        Job::Builder(p) => {
            // One new recipe session per Builder run; the gateway serves only the
            // projection's tools for its duration.
            d.gateway.restrict(Some(p.tools.clone()));
            *d.session_kind.lock().expect("kind") = "builder";
            if let Err(r) = goose
                .open_session(json!({"recipeDeeplink": p.deeplink}), p.tools.clone())
                .await
            {
                return finish(&d, "refused", Some(r));
            }
            if let Err(r) = goose
                .set_session_instructions(SYSTEM_PROMPT_KEY, &p.system_prompt)
                .await
            {
                return finish(&d, "refused", Some(r));
            }
            p.task
        }
    };
    let offset = goose.observed()["assistant_text"]
        .as_str()
        .map_or(0, str::len);
    let instance = d.goose_states.lock().expect("states").current;
    let candidate = (goose.session_id(), goose.pid, instance.unwrap_or(0));
    let mut dispatched = None;
    set_run(&d, &run_id, |r| {
        r.status = "running".into();
        r.text_offset = offset;
        r.goose_candidate = Some(candidate);
        dispatched = Some(r.dispatched.clone());
    });
    let dispatched = dispatched.expect("run");
    let key = d
        .runs
        .lock()
        .expect("runs")
        .get(&run_id)
        .map(|r| r.caller_key.clone());
    // No await between this check and installing the caller: a Stop latched
    // after it also clears the caller (gateway admission refuses), and the
    // adapter re-checks the latch before writing the prompt.
    if stop.load(Ordering::SeqCst) {
        return finish(&d, "cancelled", None);
    }
    d.gateway.set_caller(key.clone());
    let result = goose.prompt(&text, &stop, &dispatched).await;
    let all = goose.observed()["assistant_text"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let reply = all.get(offset..).unwrap_or("").to_owned();
    set_run(&d, &run_id, |r| r.output = Some(reply));
    let (status, refusal) = settle_prompt(result, dispatched.load(Ordering::SeqCst));
    if status == "outcome_unknown" {
        // The turn may still be running inside Goose: it must never leak into
        // a later run (late tool calls, text). Stop this Goose process before
        // the run releases the profile; the next run gets a new one.
        retire_goose(&d, key.as_deref()).await;
    }
    finish(&d, status, refusal)
}

async fn poll(State(d): State<Arc<Dev>>, h: HeaderMap, raw: axum::body::Bytes) -> Response {
    let b: RunRef = guard!(d, h, raw, RunRef);
    match d.snapshot(&b.run_id).await {
        Some(s)
            if s["profile_id"] == b.profile_id.as_str()
                && s["session_id"] == b.session_id.as_str() =>
        {
            Json(s).into_response()
        }
        _ => bad(StatusCode::NOT_FOUND, "unknown_run"),
    }
}

async fn respond(State(d): State<Arc<Dev>>, h: HeaderMap, raw: axum::body::Bytes) -> Response {
    let b: RespondBody = guard!(d, h, raw, RespondBody);
    if b.schema != "openbox.goose_dev.respond.v1" {
        return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
    }
    let decision = match b.decision.as_str() {
        "approve" => Decision::Approve,
        "deny" => Decision::Deny,
        _ => return bad(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
    };
    let key = {
        let runs = d.runs.lock().expect("runs");
        match runs.get(&b.run_id) {
            Some(r)
                if b.profile_id == d.cfg.profile_id
                    && r.session_id == b.session_id
                    && r.attempt_id == b.attempt_id =>
            {
                r.caller_key.clone()
            }
            _ => return bad(StatusCode::CONFLICT, "approval_foreign"),
        }
    };
    // Only an approval of an invocation attributed to this run can be answered
    // with this run's identity.
    let Some(rec) = d.core.records().into_iter().find(|r| {
        r.caller.id == key
            && r.approval
                .as_ref()
                .is_some_and(|a| a.approval_id == b.interaction_id)
    }) else {
        return bad(StatusCode::CONFLICT, "approval_foreign");
    };
    let req = Respond {
        binding_id: rec.binding_id.clone(),
        binding_generation: rec.binding_generation,
        invocation_id: rec.invocation_id.clone(),
        approval_id: b.interaction_id.clone(),
        arguments_sha256: b.arguments_sha256.clone(),
        decision,
    };
    match d.core.respond(&req) {
        Ok(()) => Json(d.snapshot(&b.run_id).await).into_response(),
        Err(r) => bad(StatusCode::CONFLICT, r.code()),
    }
}

async fn cancel(State(d): State<Arc<Dev>>, h: HeaderMap, raw: axum::body::Bytes) -> Response {
    let b: RunRef = guard!(d, h, raw, RunRef);
    let key = {
        let runs = d.runs.lock().expect("runs");
        match runs.get(&b.run_id) {
            Some(r) if r.session_id == b.session_id && b.profile_id == d.cfg.profile_id => {
                // Latch first, before any await: from here no later phase of
                // this run may create a prompt or admit a tool call.
                r.stop.store(true, Ordering::SeqCst);
                r.caller_key.clone()
            }
            _ => return bad(StatusCode::NOT_FOUND, "unknown_run"),
        }
    };
    // Stop the shared Goose turn only when this run is the active one; a
    // finished run's cancel must not stop another run.
    let active = d.active.lock().expect("active").as_deref() == Some(b.run_id.as_str());
    if active {
        // New gateway calls are refused from now on (no active caller).
        d.gateway.set_caller(None);
        // During Goose startup the slot is held and no prompt exists yet; the
        // latch stops the run when startup returns. Otherwise send
        // `session/cancel` (ordered after any prompt already written).
        let g = d.goose.try_lock().ok().and_then(|g| g.clone());
        if let Some(g) = g {
            g.cancel().await;
        }
    }
    for r in d.core.records() {
        if r.caller.id == key && r.outcome.is_none() {
            d.core.cancel(&r.invocation_id);
        }
    }
    Json(d.snapshot(&b.run_id).await).into_response()
}

fn toolkit_for_environment(env: &str) -> String {
    match env {
        "env.python.core" => "core".into(),
        // PuPu lists OpenBox's Rust tool under its dev toolkit `openbox.dev`.
        "env.rust.core" => "openbox.dev".into(),
        other => other.into(),
    }
}

/// Canonical form of a path that may not exist yet: the nearest existing
/// ancestor is canonicalized (resolving symlinks) and the rest appended.
fn resolve_maybe_missing(p: &std::path::Path) -> std::io::Result<PathBuf> {
    if let Ok(c) = p.canonicalize() {
        return Ok(c);
    }
    let parent = p
        .parent()
        .ok_or_else(|| std::io::Error::other("path has no existing ancestor"))?;
    let name = p
        .file_name()
        .ok_or_else(|| std::io::Error::other("path ends in '..'"))?;
    Ok(resolve_maybe_missing(parent)?.join(name))
}

pub async fn run(args: &[String]) -> std::io::Result<()> {
    let [config] = args else {
        return Err(std::io::Error::other("usage: --dev-goose <config.json>"));
    };
    let cfg: DevConfig = serde_json::from_slice(&std::fs::read(config)?)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    // The dev workspace and the Host-owned profile (which holds the Goose start
    // dir and Goose home) must not overlap: a gateway tool could otherwise write
    // skills, plugins or config that Goose reads. Checked before anything is
    // created, so a refused config leaves nothing behind.
    let ws = cfg.workspace_root.canonicalize()?;
    let profile = resolve_maybe_missing(&cfg.profile_root)?;
    if ws.starts_with(&profile) || profile.starts_with(&ws) {
        return Err(std::io::Error::other(
            "workspace_root and profile_root overlap; refused",
        ));
    }
    std::fs::create_dir_all(&cfg.profile_root)?;
    let children_path = cfg.profile_root.join("children.json");
    let journal = cfg.profile_root.join("invocations.jsonl");
    let previous_children = confirm_previous_children(&children_path);
    // Children of an earlier generation that could not be confirmed gone stay
    // in the record (and keep this generation from starting Goose) until a
    // later start confirms them gone.
    let (carried_children, unresolved_refusal) =
        recovery_state(&children_path, &previous_children)?;
    let recovered = recover(&journal)?;
    let generation = std::fs::read_to_string(cfg.profile_root.join("generation"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    std::fs::write(cfg.profile_root.join("generation"), generation.to_string())?;
    let mut routes = HashMap::new();
    let mut workers = vec![];
    let mut refusals = vec![];
    for e in &cfg.environments {
        let record = read_record(&e.record).map_err(|e| std::io::Error::other(e.to_string()))?;
        let spec = WorkerSpec {
            record: record.clone(),
            dir: e.dir.clone(),
            workspace_roots: vec![cfg.workspace_root.clone()],
            home: cfg
                .profile_root
                .join("homes")
                .join(format!("{}-g{generation}", record.environment_id)),
            stderr_log: cfg
                .profile_root
                .join(format!("{}.stderr.log", record.environment_id)),
            extra_args: vec![],
        };
        match Worker::start(spec).await {
            Ok(w) => {
                for d in w.describe["tools"].as_array().cloned().unwrap_or_default() {
                    let name = d["name"].as_str().unwrap_or_default().to_owned();
                    if routes.contains_key(&name) {
                        refusals.push(json!({"environment_id": w.environment_id, "refused": format!("duplicate_tool:{name}")}));
                        continue;
                    }
                    routes.insert(
                        name,
                        Route {
                            worker: w.clone(),
                            descriptor: d,
                        },
                    );
                }
                workers.push(w);
            }
            Err(e) => refusals
                .push(json!({"environment_id": record.environment_id, "refused": e.to_string()})),
        }
    }
    let core = Core::new(
        CoreConfig {
            binding_id: format!("{}-binding", cfg.profile_id),
            generation,
            binding_rev: format!("{}-g{generation}", cfg.profile_id),
            approval_ttl: Duration::from_millis(cfg.approval_ttl_ms),
            cancel_grace: Duration::from_millis(cfg.cancel_grace_ms),
            journal,
        },
        Policy {
            revision: cfg.policy_revision.clone(),
            needs_approval: cfg.needs_approval.iter().cloned().collect::<HashSet<_>>(),
            deny: cfg.deny.iter().cloned().collect(),
        },
        routes,
    )?;
    let pairing = Arc::new(Pairing::default());
    let gateway = Gateway::start(
        core.clone(),
        "goose-dev-session",
        Duration::from_secs(1800),
        Some(pairing.clone()),
    )
    .await?;
    // No run is active yet: Goose calls are refused until a run starts.
    gateway.set_caller(None);
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let authority = listener.local_addr()?.to_string();
    let dev = Arc::new(Dev {
        cfg: cfg.clone(),
        generation,
        core: core.clone(),
        gateway,
        pairing,
        workers: workers.clone(),
        goose: Mutex::new(None),
        goose_refusal: std::sync::Mutex::new(unresolved_refusal),
        runs: std::sync::Mutex::new(HashMap::new()),
        active: std::sync::Mutex::new(None),
        goose_session_owner: std::sync::Mutex::new(None),
        session_kind: std::sync::Mutex::new("chat"),
        goose_states: std::sync::Mutex::new(GooseObservations::default()),
        goose_restarts: std::sync::atomic::AtomicU64::new(0),
        unconfirmed_goose: std::sync::Mutex::new(carried_children),
        process_budget: std::sync::Mutex::new(None),
        children_path,
        token: random_id()?,
        authority: authority.clone(),
    });
    dev.record_children(None);
    let router = Router::new()
        .route("/v1/dev/goose/capabilities", post(capabilities))
        .route("/v1/dev/goose/start", post(start))
        .route("/v1/dev/goose/poll", post(poll))
        .route("/v1/dev/goose/respond", post(respond))
        .route("/v1/dev/goose/cancel", post(cancel))
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(dev.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    {
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({
                "schema": "openbox.goose_dev.bootstrap.v1",
                "host_pid": std::process::id(),
                "generation": generation,
                "endpoint": format!("http://{authority}"),
                "token": dev.token,
                "workers": workers.iter().map(|w| json!({"environment_id": w.environment_id, "env_rev": w.env_rev, "pid": w.pid})).collect::<Vec<_>>(),
                "refusals": refusals,
                "previous_children": previous_children,
                "recovered_unknown": recovered.iter().map(|r| r.invocation_id.clone()).collect::<Vec<_>>(),
            })
        )?;
        out.flush()?;
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    // Orderly stop: cancel Goose's turn, revoke the gateway token and cancel open
    // invocations, stop Goose and the workers, record exits only when observed.
    let goose = dev.goose.lock().await.clone();
    // Polls are still served until the server stops: from here the current
    // Goose instance is `stopping` (reported unknown), then exited/unknown
    // per what the stop observed.
    let shutting = dev.goose_states.lock().expect("states").current;
    dev.goose_states
        .lock()
        .expect("states")
        .set(shutting, "stopping");
    if let Some(g) = &goose {
        let _ = tokio::time::timeout(CANCEL_WRITE_LIMIT, g.cancel()).await;
    }
    dev.gateway.revoke();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut exits = vec![];
    // Each child's record (pid + start time) is taken before it is stopped;
    // an entry stays in the children record unless its exit was observed.
    let mut stopped: Vec<(Value, &'static str)> = vec![];
    if let Some(g) = &goose {
        let record = json!({"role":"goose","pid":g.pid,"pgid":g.pid,"start_time":start_time(g.pid),
                            "generation":generation,"binary_sha256":GOOSE_BINARY_SHA256});
        let exit = g.stop().await;
        dev.goose_states.lock().expect("states").set(
            shutting,
            if exit == "exited" {
                "exited"
            } else {
                "unknown"
            },
        );
        exits.push(json!({"role":"goose","pid":g.pid,"exit":exit}));
        stopped.push((record, exit));
    }
    for w in &workers {
        let record = json!({"role":"worker","environment_id":w.environment_id,"pid":w.pid,"pgid":w.pid,
                            "start_time":start_time(w.pid),"generation":generation});
        let exit = w.stop().await;
        exits.push(
            json!({"role":"worker","environment_id":w.environment_id,"pid":w.pid,"exit":exit}),
        );
        stopped.push((record, exit));
    }
    server.abort();
    let unconfirmed = dev.unconfirmed_goose.lock().expect("unconfirmed").clone();
    write_shutdown_children(&dev.children_path, &stopped, &unconfirmed)?;
    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "{}",
        json!({"schema":"openbox.goose_dev.stop.v1","exits":exits,
        "goose_observed": goose.as_ref().map(|g| g.observed()), "records": core.records()})
    )?;
    out.flush()
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unconfirmed_replaced_goose_is_kept_and_the_replacement_refused() {
        let old = serde_json::json!({"role":"goose","pid":4242,"pgid":4242,"start_time":"Sat Dec  5 20:00:00 2026","generation":1});
        let mut unconfirmed = vec![];
        for exit in ["unknown", "killed"] {
            let r = super::after_replaced_stop(exit, old.clone(), &mut unconfirmed);
            assert_eq!(r.expect("refused").code, "goose_unavailable");
        }
        assert_eq!(unconfirmed, vec![old.clone(), old.clone()]);
        // An observed exit adds nothing and lets the replacement go ahead.
        assert!(super::after_replaced_stop("exited", old.clone(), &mut unconfirmed).is_none());
        assert_eq!(unconfirmed.len(), 2);
        // The children record keeps it next to the current processes, so the
        // next Host start's confirm_previous_children finds it.
        let worker = serde_json::json!({"role":"worker","pid":10});
        let rec = super::children_record(vec![worker.clone()], &unconfirmed[..1]);
        assert_eq!(rec, vec![worker, old]);
    }

    /// The function the Host's shutdown path calls: a replaced Goose that
    /// never confirmed its exit, and any child whose stop did not observe an
    /// exit, survive an ordinary shutdown in the children record; observed
    /// exits are dropped.
    #[test]
    fn shutdown_keeps_every_child_whose_exit_was_not_observed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("children.json");
        let old_goose =
            serde_json::json!({"role":"goose","pid":4242,"start_time":"t0","generation":1});
        let goose = serde_json::json!({"role":"goose","pid":5000,"start_time":"t1","generation":1});
        let worker_ok =
            serde_json::json!({"role":"worker","pid":5001,"start_time":"t2","generation":1});
        let worker_unknown =
            serde_json::json!({"role":"worker","pid":5002,"start_time":"t3","generation":1});
        let stopped = vec![
            (goose.clone(), "exited"),
            (worker_ok.clone(), "exited"),
            (worker_unknown.clone(), "unknown"),
        ];
        let written =
            super::write_shutdown_children(&path, &stopped, std::slice::from_ref(&old_goose))
                .unwrap();
        let on_disk: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk, written);
        assert_eq!(on_disk, vec![worker_unknown, old_goose]);
        // Everything observed: the record is empty.
        let none = super::write_shutdown_children(&path, &[(goose, "exited")], &[]).unwrap();
        assert!(none.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), b"[]");
    }

    /// The next-start path: `run` calls `confirm_previous_children` and then
    /// `recovery_state`; an unresolved previous child is carried (original
    /// record) and Goose is refused; a confirmed-gone child is not carried.
    #[test]
    fn next_start_carries_unresolved_children_and_refuses_goose() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("children.json");
        // A real, already-exited process: confirmed gone by the real check.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone_pid = child.id();
        child.wait().unwrap();
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!([{"role":"goose","pid":gone_pid,"pgid":gone_pid,"start_time":"gone"}])).unwrap(),
        )
        .unwrap();
        let previous = super::confirm_previous_children(&path);
        assert!(
            previous[0]["termination"]
                .as_str()
                .unwrap()
                .starts_with("confirmed_gone")
        );
        let (carried, refusal) = super::recovery_state(&path, &previous).unwrap();
        assert!(carried.is_empty() && refusal.is_none());

        // An unresolved one (what confirm_previous_children reports when the
        // group would not go away) is carried with its original record.
        let old = serde_json::json!({"role":"goose","pid":4242,"pgid":4242,"start_time":"t0","generation":3});
        let unresolved = vec![
            serde_json::json!({"previous": old, "termination": "unknown", "group_members_found": [4242]}),
            serde_json::json!({"previous": {"role":"worker","pid":7}, "termination": "confirmed_gone", "group_members_found": []}),
        ];
        let (carried, refusal) = super::recovery_state(&path, &unresolved).unwrap();
        assert_eq!(carried, vec![old.clone()]);
        assert_eq!(refusal.expect("goose refused").code, "goose_unavailable");
        // ... and it is what this generation's children record will contain.
        assert_eq!(super::children_record(vec![], &carried), vec![old]);

        // An unreadable record is kept aside and keeps refusing on later starts.
        std::fs::write(&path, b"not json").unwrap();
        let previous = super::confirm_previous_children(&path);
        let (_, refusal) = super::recovery_state(&path, &previous).unwrap();
        assert!(refusal.is_some());
        assert_eq!(
            std::fs::read(path.with_extension("json.unresolved")).unwrap(),
            b"not json"
        );
        std::fs::write(&path, b"[]").unwrap();
        let (_, refusal) =
            super::recovery_state(&path, &super::confirm_previous_children(&path)).unwrap();
        assert!(
            refusal.is_some(),
            "still unresolved until the kept record is removed"
        );
    }

    /// A run's Goose state comes from what the Host observed, never from which
    /// process is current: a stop in progress or an unconfirmed stop is unknown.
    #[test]
    fn goose_state_is_what_the_host_observed() {
        use super::observed_goose_state as st;
        assert_eq!(st(Some("running"), true), "running");
        assert_eq!(st(Some("running"), false), "exited");
        assert_eq!(st(Some("stopping"), true), "unknown");
        assert_eq!(st(Some("stopping"), false), "unknown");
        assert_eq!(st(Some("exited"), false), "exited");
        assert_eq!(st(Some("unknown"), false), "unknown");
        assert_eq!(st(None, true), "unknown");
    }

    /// A run whose prompt was never written reports no Goose identity, even
    /// though a session and process had been chosen for it; a sent or
    /// possibly-sent prompt keeps the run's own identity whatever is current.
    #[test]
    fn a_run_reports_goose_identity_only_for_a_written_prompt() {
        use super::super::adapter::{DISPATCH_NONE, DISPATCH_SENT, DISPATCH_UNKNOWN};
        let cand = ("sess-a".to_owned(), 100u32, 1u64);
        let other = Some(("sess-b".to_owned(), 200u32, 2u64));
        let state = |instance: u64| if instance == 1 { "unknown" } else { "running" };
        let v = super::run_goose_view(
            Some(&cand),
            DISPATCH_NONE,
            "cancelled",
            other.clone(),
            &state,
        );
        assert_eq!(v["process_state"], "not_started");
        assert!(v["pid"].is_null() && v["session_id"].is_null());
        let v = super::run_goose_view(Some(&cand), DISPATCH_NONE, "refused", None, &state);
        assert_eq!(v["process_state"], "not_started");
        for d in [DISPATCH_SENT, DISPATCH_UNKNOWN] {
            let v = super::run_goose_view(Some(&cand), d, "completed", other.clone(), &state);
            assert_eq!(v["pid"], 100);
            assert_eq!(v["session_id"], "sess-a");
            assert_eq!(
                v["process_state"], "unknown",
                "observed state, not the current process's"
            );
        }
        let v = super::run_goose_view(None, DISPATCH_NONE, "starting", other, &state);
        assert_eq!(v["pid"], 200);
    }

    /// A children record that exists but cannot be read (invalid UTF-8) is
    /// unresolved, through the startup chain: confirm_previous_children ->
    /// recovery_state keeps a copy and refuses Goose; if the copy cannot be
    /// kept, startup fails instead of overwriting the original.
    #[test]
    fn unreadable_children_record_fails_closed_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("children.json");
        std::fs::write(&path, [0xff_u8, 0xfe, 0x00, b'[']).unwrap();
        let previous = super::confirm_previous_children(&path);
        assert_eq!(previous[0]["termination"], "unknown");
        let (carried, refusal) = super::recovery_state(&path, &previous).unwrap();
        assert!(carried.is_empty());
        let refusal = refusal.expect("refused");
        assert_eq!(refusal.code, "goose_unavailable");
        assert!(
            refusal
                .detail
                .contains(&path.with_extension("json.unresolved").display().to_string())
                && refusal.detail.contains("Manual step"),
            "{}",
            refusal.detail
        );
        assert_eq!(
            std::fs::read(path.with_extension("json.unresolved")).unwrap(),
            [0xff_u8, 0xfe, 0x00, b'[']
        );
        // The copy cannot be kept (its name is taken by a directory): error.
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("children.json");
        std::fs::write(&path2, [0xff_u8]).unwrap();
        std::fs::create_dir(path2.with_extension("json.unresolved")).unwrap();
        let previous2 = super::confirm_previous_children(&path2);
        let err = super::recovery_state(&path2, &previous2)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("children.json.unresolved") && err.contains("Manual step"),
            "{err}"
        );
        // A missing record is the only "no previous children".
        let none = super::confirm_previous_children(&dir.path().join("absent.json"));
        assert!(none.is_empty());
    }

    /// The run's terminal status from the prompt's real result and dispatch.
    #[test]
    fn an_uncertain_prompt_outcome_is_never_a_plain_failure() {
        use super::super::adapter::{DISPATCH_NONE, DISPATCH_SENT, DISPATCH_UNKNOWN};
        use serde_json::json;
        let transport =
            || Ok(json!({"error":{"code":-32000,"message":"x"},"openbox_transport_error":true}));
        assert_eq!(
            super::settle_prompt(transport(), DISPATCH_UNKNOWN).0,
            "outcome_unknown"
        );
        assert_eq!(
            super::settle_prompt(transport(), DISPATCH_SENT).0,
            "outcome_unknown"
        );
        assert_eq!(super::settle_prompt(transport(), DISPATCH_NONE).0, "failed");
        // Goose's own JSON-RPC error answer is a definite failure.
        let goose_error = Ok(json!({"error":{"code":-32602,"message":"bad"}}));
        assert_eq!(super::settle_prompt(goose_error, DISPATCH_SENT).0, "failed");
        let done = Ok(json!({"result":{"stopReason":"end_turn"}}));
        assert_eq!(super::settle_prompt(done, DISPATCH_SENT).0, "completed");
        let not_sent = Ok(json!({"result":{"stopReason":"cancelled"},"prompt_sent":false}));
        assert_eq!(super::settle_prompt(not_sent, DISPATCH_NONE).0, "cancelled");
        let refused = Err(super::Refusal {
            code: "no_skills".into(),
            detail: String::new(),
        });
        let (status, r) = super::settle_prompt(refused, DISPATCH_NONE);
        assert_eq!((status, r.unwrap().code.as_str()), ("refused", "no_skills"));
        assert_eq!(
            super::settle_prompt(Ok(json!({})), DISPATCH_SENT).0,
            "outcome_unknown"
        );
    }

    /// Two Goose instances that get the same pid keep separate observations.
    #[test]
    fn a_recycled_pid_never_takes_over_an_earlier_instance() {
        let mut obs = super::GooseObservations::default();
        let first = obs.start(777, Some("t-first".into()));
        obs.set(Some(first), "stopping");
        assert_eq!(obs.state(first, &|_| Ok(Some("t-first".into()))), "unknown");
        obs.set(Some(first), "exited");
        // The OS gives the same pid to the replacement.
        let second = obs.start(777, Some("t-second".into()));
        assert_ne!(first, second);
        let now = |_: u32| Ok(Some("t-second".to_owned()));
        assert_eq!(obs.state(first, &now), "exited");
        assert_eq!(obs.state(second, &now), "running");
        // An unconfirmed stop of the first never reads as the second's state.
        let mut obs2 = super::GooseObservations::default();
        let a = obs2.start(888, Some("ta".into()));
        obs2.set(Some(a), "unknown");
        let b = obs2.start(888, Some("tb".into()));
        assert_eq!(obs2.state(a, &|_| Ok(Some("tb".into()))), "unknown");
        assert_eq!(obs2.state(b, &|_| Ok(Some("tb".into()))), "running");
        // A running instance whose pid now has another start time has exited.
        assert_eq!(obs2.state(b, &|_| Ok(Some("other".into()))), "exited");
        assert_eq!(obs2.state(b, &|_| Ok(None)), "exited");
        // Start time unreadable (now, or when it started): unknown, not exited.
        assert_eq!(obs2.state(b, &|_| Err(())), "unknown");
        let c = obs2.start(999, None);
        assert_eq!(obs2.state(c, &|_| Ok(Some("x".into()))), "unknown");
    }

    /// The real output-reading path: Goose's stdout ends (or cannot be read)
    /// while a written prompt waits -> the reply the reader hands back is a
    /// transport failure -> the run settles outcome_unknown, not failed.
    #[tokio::test]
    async fn goose_output_ending_mid_prompt_settles_unknown() {
        use super::super::adapter::{DISPATCH_SENT, read_goose_output};
        use tokio::io::AsyncWriteExt;
        for tail in [&b""[..], &[0xff_u8, 0xfe, b'\n'][..]] {
            let (mut writer, reader) = tokio::io::duplex(1024);
            let pending: super::super::adapter::Pending = Default::default();
            let (tx, rx) = tokio::sync::oneshot::channel();
            pending.lock().await.insert(7, tx);
            // A reply to another request is routed normally first.
            let (tx_other, rx_other) = tokio::sync::oneshot::channel();
            pending.lock().await.insert(8, tx_other);
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":8,\"result\":{}}\n")
                .await
                .unwrap();
            writer.write_all(tail).await.unwrap();
            drop(writer); // Goose exits
            read_goose_output(
                reader,
                pending.clone(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            )
            .await;
            assert_eq!(rx_other.await.unwrap()["result"], serde_json::json!({}));
            let reply = rx.await.unwrap();
            assert_eq!(reply["openbox_transport_error"], true);
            assert_eq!(
                super::settle_prompt(Ok(reply), DISPATCH_SENT).0,
                "outcome_unknown"
            );
        }
    }

    /// "No such process" only from the kernel (ESRCH); a live process has a
    /// start time.
    #[test]
    fn read_start_time_tells_gone_from_present() {
        let me = std::process::id();
        assert!(matches!(super::read_start_time(me), Ok(Some(_))));
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        assert_eq!(super::read_start_time(gone), Ok(None));
    }

    #[test]
    fn replacement_goose_processes_get_their_own_directory() {
        assert_eq!(super::goose_dir_name(3, 0), "g3");
        assert_eq!(super::goose_dir_name(3, 1), "g3-p1");
        assert_eq!(super::goose_dir_name(3, 2), "g3-p2");
    }
}
