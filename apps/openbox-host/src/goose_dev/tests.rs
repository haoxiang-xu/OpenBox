//! Unit tests for the invocation core, worker supervisor and gateway, run in CI.
//!
//! Label: fake-protocol. The worker here is a real child process speaking
//! `openbox.worker.v1`, but it is a small stdlib-Python stand-in with scripted
//! tools, not the Python/Rust workers of `workers/`. Actual-worker evidence is
//! `apps/openbox-host/tests/goose_dev_tools_actual.py`.

use super::core::{
    Caller, Core, CoreConfig, Decision, Policy, Record, Respond, RespondRefusal, Route,
    read_journal, recover,
};
use super::env::ToolEnvironment;
use super::gateway::Gateway;
use super::worker::{Worker, WorkerSpec};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Scripted stand-in worker. Tools:
/// - `echo`: returns its arguments;
/// - `hold`: blocks until the file `release` exists, then returns;
/// - `spawn_child`: starts `/bin/sleep 600` in the worker's group, writes
///   "<worker pid> <child pid>" to `pid_file`, then blocks.
///
/// Every invoke message the worker receives is appended verbatim to
/// `<env>/invokes.jsonl`, so tests can assert on the actual wire.
const FAKE_WORKER: &str = r#"#!/usr/bin/env python3
import json, os, signal, subprocess, sys, threading, time
S = "openbox.worker.v1"
out = threading.Lock()
def send(m):
    m["schema"] = S
    with out:
        sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()
TOOLS = [{"name": n, "description": n, "input_schema": {"type": "object"}, "result_schema": {"type": "object"},
          "effect_class": "read", "host_services": []} for n in ("echo", "hold", "spawn_child")]
def run(m):
    a = m["arguments"]; t = m["tool"]
    if t == "hold":
        while not os.path.exists(a["release"]): time.sleep(0.02)
    if t == "spawn_child":
        c = subprocess.Popen(["/bin/sleep", "600"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        open(a["pid_file"], "w").write(f"{os.getpid()} {c.pid}\n")
        c.wait()
    send({"type": "outcome", "invocation_id": m["invocation_id"], "status": "completed", "result": a,
          "error": None, "result_sha256": "0" * 64, "artifact_refs": []})
for line in sys.stdin:
    m = json.loads(line)
    if m["type"] == "describe":
        send({"type": "describe_result", "environment_id": "env.fake", "tools": TOOLS,
              "process": {"pid": os.getpid(), "executable": os.path.realpath(sys.argv[0])}})
    elif m["type"] == "invoke":
        with open(os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(sys.argv[0]))), "invokes.jsonl"), "a") as f:
            f.write(json.dumps(m) + "\n")
        threading.Thread(target=run, args=(m,), daemon=True).start()
if os.getpgrp() == os.getpid():
    os.killpg(os.getpgrp(), signal.SIGKILL)
"#;

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    core: Arc<Core>,
    worker: Arc<Worker>,
}

fn descriptors() -> Vec<Value> {
    ["echo", "hold", "spawn_child"]
        .iter()
        .map(|n| json!({"name": n, "description": n, "input_schema": {"type": "object"},
                        "result_schema": {"type": "object"}, "effect_class": "read", "host_services": []}))
        .collect()
}

async fn fixture(needs_approval: &[&str], ttl_ms: u64) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let env = root.join("env");
    std::fs::create_dir_all(env.join("bin")).unwrap();
    let bin = env.join("bin/openbox-rs-worker");
    std::fs::write(&bin, FAKE_WORKER).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(env.join("Cargo.lock"), b"fake").unwrap();
    let record = ToolEnvironment::pin("env.fake", "rust", &env, &descriptors()).unwrap();
    let worker = Worker::start(WorkerSpec {
        record,
        dir: env,
        workspace_roots: vec![root.clone()],
        home: root.join("home"),
        stderr_log: root.join("worker.log"),
        extra_args: vec![],
    })
    .await
    .expect("fake worker starts");
    let routes: HashMap<String, Route> = descriptors()
        .into_iter()
        .map(|d| {
            (
                d["name"].as_str().unwrap().to_owned(),
                Route {
                    worker: worker.clone(),
                    descriptor: d,
                },
            )
        })
        .collect();
    let core = Core::new(
        CoreConfig {
            binding_id: "b1".into(),
            generation: 1,
            binding_rev: "rev1".into(),
            approval_ttl: Duration::from_millis(ttl_ms),
            cancel_grace: Duration::from_millis(300),
            journal: root.join("journal.jsonl"),
        },
        policy("p1", needs_approval),
        routes,
    )
    .unwrap();
    Fixture {
        _tmp: tmp,
        root,
        core,
        worker,
    }
}

fn policy(rev: &str, needs: &[&str]) -> Policy {
    Policy {
        revision: rev.into(),
        needs_approval: needs.iter().map(|s| s.to_string()).collect(),
        deny: HashSet::new(),
    }
}

fn caller() -> Caller {
    Caller {
        kind: "goose_gateway".into(),
        id: "s1".into(),
    }
}

/// Invoke messages the fake worker actually received.
fn invokes(f: &Fixture) -> Vec<Value> {
    std::fs::read_to_string(f.root.join("env/invokes.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

async fn pending(core: &Core, id: &str) -> Record {
    for _ in 0..200 {
        if let Some(r) = core.record(id)
            && r.approval.as_ref().is_some_and(|a| a.decision == "pending")
        {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no pending approval for {id}");
}

async fn settled(core: &Core, id: &str) -> Record {
    for _ in 0..400 {
        if let Some(r) = core.record(id)
            && r.outcome.is_some()
        {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no outcome for {id}");
}

fn answer(r: &Record, decision: Decision) -> Respond {
    Respond {
        binding_id: r.binding_id.clone(),
        binding_generation: r.binding_generation,
        invocation_id: r.invocation_id.clone(),
        approval_id: r.approval.as_ref().unwrap().approval_id.clone(),
        arguments_sha256: r.arguments_sha256.clone(),
        decision,
    }
}

#[tokio::test]
async fn approve_completes_and_journal_records_every_step() {
    let f = fixture(&["echo"], 5000).await;
    let (id, rx) = f
        .core
        .call(caller(), "echo", json!({"x": 1}), None)
        .unwrap();
    let r = pending(&f.core, &id).await;
    f.core.respond(&answer(&r, Decision::Approve)).unwrap();
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "completed");
    assert_eq!(reply.result, Some(json!({"x": 1})));
    let rec = settled(&f.core, &id).await;
    assert!(!rec.late);
    assert!(rec.dispatch.as_ref().unwrap().sent);
    let journal = std::fs::read_to_string(f.root.join("journal.jsonl")).unwrap();
    assert!(
        journal.lines().count() >= 5,
        "admit, approval, decision, intent, sent, outcome"
    );
}

#[tokio::test]
async fn respond_refusals_change_nothing() {
    let f = fixture(&["echo"], 5000).await;
    let (id, rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    let r = pending(&f.core, &id).await;
    let base = answer(&r, Decision::Approve);
    let cases = [
        (
            Respond {
                binding_id: "other".into(),
                ..base.clone()
            },
            RespondRefusal::Foreign,
        ),
        (
            Respond {
                binding_generation: 2,
                ..base.clone()
            },
            RespondRefusal::Stale,
        ),
        (
            Respond {
                approval_id: "0".repeat(32),
                ..base.clone()
            },
            RespondRefusal::Foreign,
        ),
        (
            Respond {
                arguments_sha256: "0".repeat(64),
                ..base.clone()
            },
            RespondRefusal::ArgumentsMismatch,
        ),
        (
            Respond {
                invocation_id: "missing".into(),
                ..base.clone()
            },
            RespondRefusal::Unknown,
        ),
    ];
    for (req, want) in cases {
        assert_eq!(f.core.respond(&req), Err(want));
    }
    assert_eq!(
        f.core.record(&id).unwrap().approval.unwrap().decision,
        "pending"
    );
    f.core.respond(&base).unwrap();
    assert_eq!(rx.await.unwrap().status, "completed");
    assert_eq!(f.core.respond(&base), Err(RespondRefusal::AlreadyDecided));
}

#[tokio::test]
async fn expired_approval_is_denied_and_never_dispatched() {
    let f = fixture(&["echo"], 150).await;
    let (id, rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    let r = pending(&f.core, &id).await;
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "denied");
    let rec = settled(&f.core, &id).await;
    assert_eq!(rec.approval.as_ref().unwrap().decision, "expired");
    assert!(rec.dispatch.is_none());
    assert_eq!(
        f.core.respond(&answer(&r, Decision::Approve)),
        Err(RespondRefusal::Expired)
    );
}

#[tokio::test]
async fn new_policy_revision_cancels_open_approvals() {
    let f = fixture(&["echo"], 5000).await;
    let (id, rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    let r = pending(&f.core, &id).await;
    f.core.set_policy(policy("p2", &["echo"]));
    assert_eq!(rx.await.unwrap().status, "cancelled");
    let rec = settled(&f.core, &id).await;
    assert!(rec.dispatch.is_none());
    assert!(f.core.respond(&answer(&r, Decision::Approve)).is_err());
}

/// Review defect 2: a caller that stops waiting during approval must not leave an
/// approval that can still trigger the effect later.
#[tokio::test]
async fn caller_gone_during_approval_cancels_and_dispatches_nothing() {
    let f = fixture(&["echo"], 5000).await;
    let (id, rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    let r = pending(&f.core, &id).await;
    drop(rx);
    let rec = settled(&f.core, &id).await;
    assert_eq!(rec.approval.as_ref().unwrap().decision, "cancelled");
    assert_eq!(rec.outcome.as_ref().unwrap().status, "cancelled");
    assert!(rec.dispatch.is_none());
    assert!(!rec.late, "late applies only after dispatch");
    assert!(f.core.respond(&answer(&r, Decision::Approve)).is_err());
}

#[tokio::test]
async fn cancel_during_execution_records_the_real_outcome_late() {
    let f = fixture(&[], 5000).await;
    let release = f.root.join("release");
    let (id, rx) = f
        .core
        .call(caller(), "hold", json!({"release": release}), None)
        .unwrap();
    for _ in 0..200 {
        if f.core
            .record(&id)
            .and_then(|r| r.dispatch)
            .is_some_and(|d| d.sent)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(f.core.cancel(&id));
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "cancelled");
    assert!(
        f.core.record(&id).unwrap().outcome.is_none(),
        "cancel requested is not stopped"
    );
    std::fs::write(&release, b"").unwrap();
    let rec = settled(&f.core, &id).await;
    assert_eq!(rec.outcome.as_ref().unwrap().status, "completed");
    assert!(rec.late);
}

/// Review defect 3: a killed worker must not leave its tool's child running, and
/// its open call becomes `unknown` without being re-sent.
#[tokio::test]
async fn killed_worker_gives_unknown_and_its_tool_child_is_killed() {
    let f = fixture(&[], 5000).await;
    let pid_file = f.root.join("pids");
    let (id, rx) = f
        .core
        .call(caller(), "spawn_child", json!({"pid_file": pid_file}), None)
        .unwrap();
    for _ in 0..300 {
        if pid_file.exists() && !std::fs::read_to_string(&pid_file).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let text = std::fs::read_to_string(&pid_file).unwrap();
    let mut it = text.split_whitespace().map(|x| x.parse::<i32>().unwrap());
    let (wpid, cpid) = (it.next().unwrap(), it.next().unwrap());
    assert_eq!(wpid as u32, f.worker.pid);
    // SAFETY: test-owned processes.
    unsafe { libc::kill(wpid, libc::SIGKILL) };
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "unknown");
    let rec = settled(&f.core, &id).await;
    assert!(rec.dispatch.as_ref().unwrap().sent);
    let mut gone = false;
    for _ in 0..200 {
        // SAFETY: probe only.
        if unsafe { libc::kill(cpid, 0) } != 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(gone, "tool child {cpid} survived its worker");
    assert_eq!(f.core.records().len(), 1, "nothing re-sent");
}

#[tokio::test]
async fn recover_marks_open_records_unknown_once() {
    let f = fixture(&["echo"], 5000).await;
    let (id, _rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    pending(&f.core, &id).await;
    let journal = f.root.join("journal.jsonl");
    let copy = f.root.join("crashed.jsonl");
    std::fs::copy(&journal, &copy).unwrap();
    let changed = recover(&copy).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].outcome.as_ref().unwrap().status, "unknown");
    assert!(
        recover(&copy).unwrap().is_empty(),
        "second recovery changes nothing"
    );
    let last = read_journal(&copy);
    assert_eq!(last[0].approval.as_ref().unwrap().decision, "cancelled");
}

async fn http(endpoint: &str, path: &str, token: &str, body: &Value) -> (u16, String) {
    let authority = endpoint
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let mut s = tokio::net::TcpStream::connect(&authority).await.unwrap();
    let b = body.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let code = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        code,
        out.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned(),
    )
}

/// Review defect 1: the credential Goose receives authorizes `/mcp` only.
#[tokio::test]
async fn gateway_token_cannot_reach_control_routes() {
    let f = fixture(&["echo"], 5000).await;
    let g = Gateway::start_with_test_control(f.core.clone(), "s1", Duration::from_secs(5), None)
        .await
        .unwrap();
    let decl = g.declaration();
    let goose_auth = decl["headers"]["Authorization"].as_str().unwrap();
    let goose_token = goose_auth.trim_start_matches("Bearer ");
    assert!(!decl.to_string().contains(g.control_token().unwrap()));
    let mcp_base = g.endpoint.trim_end_matches("/mcp").to_owned();
    let routes = ["records", "respond", "cancel", "direct", "policy"];
    for r in routes {
        let path = format!("/v1/dev/tools/{r}");
        let (code, _) = http(&g.control_endpoint, &path, goose_token, &json!({})).await;
        assert_eq!(code, 401, "gateway token on control route {r}");
        let (code, _) = http(&mcp_base, &path, goose_token, &json!({})).await;
        assert_eq!(
            code, 404,
            "control route {r} must not exist on the gateway listener"
        );
    }
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    assert_eq!(
        http(&g.endpoint, "/mcp", g.control_token().unwrap(), &list)
            .await
            .0,
        401
    );
    let (code, body) = http(&g.endpoint, "/mcp", goose_token, &list).await;
    assert_eq!(code, 200, "{body}");
    let (code, _) = http(
        &g.control_endpoint,
        "/v1/dev/tools/records",
        g.control_token().unwrap(),
        &json!({}),
    )
    .await;
    assert_eq!(code, 200);
}

/// Review defect 2 end to end: the MCP client disconnects during approval.
#[tokio::test]
async fn mcp_disconnect_during_approval_cancels_it() {
    let f = fixture(&["echo"], 5000).await;
    let g = Gateway::start_with_test_control(f.core.clone(), "s1", Duration::from_secs(30), None)
        .await
        .unwrap();
    let goose_token = g.token().to_owned();
    let authority = g
        .endpoint
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let mut s = tokio::net::TcpStream::connect(&authority).await.unwrap();
    let b = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"echo","arguments":{}}}).to_string();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {goose_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut id = None;
    for _ in 0..200 {
        if let Some(r) = f.core.pending_approvals().first() {
            id = Some(r.invocation_id.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id = id.expect("approval opened");
    let r = f.core.record(&id).unwrap();
    drop(s);
    let rec = settled(&f.core, &id).await;
    assert_eq!(rec.outcome.as_ref().unwrap().status, "cancelled");
    assert!(rec.dispatch.is_none());
    assert!(f.core.respond(&answer(&r, Decision::Approve)).is_err());
}

/// S1 re-review note: the caller can leave after the approval was given but
/// before the intent is written. Nothing may be dispatched in that window.
#[tokio::test]
async fn caller_gone_after_approval_before_dispatch_dispatches_nothing() {
    let f = fixture(&["echo"], 5000).await;
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *f.core.hold_before_dispatch.lock().unwrap() = Some((reached.clone(), release.clone()));
    let (id, rx) = f.core.call(caller(), "echo", json!({}), None).unwrap();
    let r = pending(&f.core, &id).await;
    f.core.respond(&answer(&r, Decision::Approve)).unwrap();
    reached.notified().await;
    drop(rx);
    release.notify_one();
    let rec = settled(&f.core, &id).await;
    assert_eq!(rec.approval.as_ref().unwrap().decision, "approved");
    assert_eq!(rec.outcome.as_ref().unwrap().status, "cancelled");
    assert!(rec.dispatch.is_none(), "dispatched after the caller left");
    assert!(!rec.late);
}

#[test]
fn pairing_takes_only_unambiguous_matches() {
    let p = super::adapter::Pairing::default();
    p.offer("write", "a", "c1");
    p.offer("read", "b", "c2");
    p.offer("read", "b", "c3");
    assert_eq!(p.take("write", "a"), Some("c1".into()));
    assert_eq!(p.take("write", "a"), None, "taken once");
    assert_eq!(p.take("read", "b"), None, "ambiguous stays unknown");
    assert_eq!(p.take("read", "x"), None);
}

#[test]
fn only_a_plain_loopback_provider_host_is_accepted() {
    use super::adapter::is_loopback_host;
    assert!(is_loopback_host("http://127.0.0.1:8080"));
    for bad in [
        "https://api.openai.com",
        "http://127.0.0.1:443@api.openai.com",
        "http://127.0.0.1:80/../x",
        "http://localhost:8080",
        "http://127.0.0.1.example.com:80",
        "http://127.0.0.1:",
    ] {
        assert!(!is_loopback_host(bad), "{bad}");
    }
}

#[test]
fn only_a_relative_provider_base_path_is_accepted() {
    use super::adapter::is_relative_base_path;
    assert!(is_relative_base_path("v1/chat/completions"));
    for bad in [
        "http://127.0.0.1:9/v1/chat/completions",
        "https://api.openai.com/v1/chat/completions",
        "/v1/chat/completions",
        "../x",
        "v1/chat:completions",
        "V1/Chat",
        "",
    ] {
        assert!(!is_relative_base_path(bad), "{bad}");
    }
}

#[test]
fn the_provider_target_keeps_the_checked_origin() {
    use super::adapter::provider_target;
    assert_eq!(
        provider_target("http://127.0.0.1:8080", Some("v1/chat/completions")).as_deref(),
        Some("http://127.0.0.1:8080/v1/chat/completions")
    );
    assert!(provider_target("http://127.0.0.1:8080", None).is_some());
    for bp in [
        "http://127.0.0.1:9/v1/chat/completions",
        "https://api.openai.com/v1/chat/completions",
        "//api.openai.com/v1",
        "/v1/chat/completions",
        "../v1",
        "v1/x:y",
    ] {
        assert!(
            provider_target("http://127.0.0.1:8080", Some(bp)).is_none(),
            "{bp}"
        );
    }
    assert!(provider_target("http://127.0.0.1:8080/extra", None).is_none());
    assert!(provider_target("http://127.0.0.1:0", None).is_none());
}

/// S2 re-review: the gateway the dev Host API uses serves no control surface at
/// all, so no token in its startup output can bypass per-run ownership.
#[tokio::test]
async fn dev_gateway_serves_no_control_routes() {
    let f = fixture(&["echo"], 5000).await;
    let g = Gateway::start(f.core.clone(), "s1", Duration::from_secs(5), None)
        .await
        .unwrap();
    assert!(g.control_token().is_none());
    assert!(g.control_endpoint.is_empty());
    let mcp_base = g.endpoint.trim_end_matches("/mcp").to_owned();
    for r in ["records", "respond", "cancel", "direct", "policy"] {
        let (code, _) = http(
            &mcp_base,
            &format!("/v1/dev/tools/{r}"),
            g.token(),
            &json!({}),
        )
        .await;
        assert_eq!(code, 404, "{r}");
    }
}

// Fence: a cancel accepted before the spawned run task first polls must stop
// dispatch. `#[tokio::test]` is a current-thread runtime, so `call` returns
// before the run task starts; the cancel lands in that window.
#[tokio::test]
async fn cancel_accepted_before_dispatch_sends_nothing_to_the_worker() {
    let f = fixture(&[], 5000).await;
    let (id, rx) = f
        .core
        .call(caller(), "echo", json!({"x": 1}), None)
        .unwrap();
    assert!(f.core.cancel(&id), "cancel accepted");
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "cancelled");
    let rec = settled(&f.core, &id).await;
    assert!(rec.dispatch.is_none(), "no dispatch intent: {rec:?}");
    assert_eq!(rec.outcome.as_ref().unwrap().status, "cancelled");
    assert!(!rec.late);
    // A later call on the same core still dispatches, so the worker is live and
    // the empty wire below is the fence, not a dead worker.
    let (id2, rx2) = f
        .core
        .call(caller(), "echo", json!({"x": 2}), None)
        .unwrap();
    assert_eq!(rx2.await.unwrap().status, "completed");
    let wire = invokes(&f);
    assert_eq!(
        wire.len(),
        1,
        "only the second call reached the worker: {wire:?}"
    );
    assert_eq!(wire[0]["invocation_id"], json!(id2));
}

#[tokio::test]
async fn close_accepted_before_dispatch_sends_nothing_to_the_worker() {
    let f = fixture(&[], 5000).await;
    let (id, rx) = f
        .core
        .call(caller(), "echo", json!({"x": 1}), None)
        .unwrap();
    f.core.close();
    let reply = rx.await.unwrap();
    assert_eq!(reply.status, "cancelled");
    let rec = settled(&f.core, &id).await;
    assert!(rec.dispatch.is_none(), "no dispatch intent: {rec:?}");
    // Give a wrongly dispatched invoke time to reach the worker's log.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(invokes(&f).is_empty(), "worker received nothing");
}

#[tokio::test]
async fn approved_invoke_carries_the_decided_approval_id() {
    let f = fixture(&["echo"], 5000).await;
    let (id, rx) = f
        .core
        .call(caller(), "echo", json!({"x": 1}), None)
        .unwrap();
    let r = pending(&f.core, &id).await;
    let approval_id = r.approval.as_ref().unwrap().approval_id.clone();
    f.core.respond(&answer(&r, Decision::Approve)).unwrap();
    assert_eq!(rx.await.unwrap().status, "completed");
    let rec = settled(&f.core, &id).await;
    let approval = rec.approval.as_ref().unwrap();
    assert_eq!(approval.decision, "approved");
    assert_eq!(approval.approval_id, approval_id);
    let wire = invokes(&f);
    assert_eq!(wire.len(), 1);
    assert_eq!(wire[0]["invocation_id"], json!(id));
    assert_eq!(wire[0]["approval_ref"], json!(approval_id), "{:?}", wire[0]);
}

#[tokio::test]
async fn allow_policy_invoke_has_no_approval_ref() {
    let f = fixture(&[], 5000).await;
    let (_id, rx) = f
        .core
        .call(caller(), "echo", json!({"x": 1}), None)
        .unwrap();
    assert_eq!(rx.await.unwrap().status, "completed");
    let wire = invokes(&f);
    assert_eq!(wire.len(), 1);
    assert_eq!(wire[0]["approval_ref"], Value::Null);
}

/// Unknown-outcome retirement (devapi::retire_goose) cancels the old run's
/// already-admitted calls through `cancel_caller_invocations`: a pending
/// approval is cancelled, a later approve is refused, the worker gets nothing;
/// another caller's call is untouched.
#[tokio::test]
async fn retiring_a_run_cancels_its_pending_approvals_only() {
    let f = fixture(&["echo"], 5000).await;
    let old = Caller {
        kind: "goose_gateway".into(),
        id: "sess/run-old/attempt-1".into(),
    };
    let other = Caller {
        kind: "goose_gateway".into(),
        id: "sess/run-new/attempt-1".into(),
    };
    let (id_old, rx_old) = f
        .core
        .call(old.clone(), "echo", json!({"x": 1}), None)
        .unwrap();
    let (id_new, _rx_new) = f.core.call(other, "echo", json!({"x": 2}), None).unwrap();
    let pending_old = pending(&f.core, &id_old).await;
    let pending_new = pending(&f.core, &id_new).await;
    assert_eq!(
        super::devapi::cancel_caller_invocations(&f.core, &old.id),
        1
    );
    assert_eq!(rx_old.await.unwrap().status, "cancelled");
    let refused = f.core.respond(&answer(&pending_old, Decision::Approve));
    assert!(refused.is_err(), "approve after retirement must be refused");
    let rec = settled(&f.core, &id_old).await;
    assert!(rec.dispatch.is_none());
    assert_eq!(rec.approval.as_ref().unwrap().decision, "cancelled");
    // The other run's approval is still open and still dispatches when approved.
    f.core
        .respond(&answer(&pending_new, Decision::Approve))
        .unwrap();
    let new_rec = settled(&f.core, &id_new).await;
    assert_eq!(new_rec.outcome.as_ref().unwrap().status, "completed");
    let wire = invokes(&f);
    assert_eq!(wire.len(), 1);
    assert_eq!(wire[0]["invocation_id"], json!(id_new));
}
