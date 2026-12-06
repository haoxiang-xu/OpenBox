//! OpenBox Rust tool worker, `openbox.worker.v1` JSON lines on stdio
//! (goose-architecture.md section 7.3, 7.5).
//!
//! The main thread is the stdin watcher: it only reads protocol lines and never
//! runs a tool, so it sees EOF even while a tool is blocked. Tools run on one
//! executor thread in arrival order. On EOF the worker kills its own process
//! group (itself and every tool child) without waiting for the running tool.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

const SCHEMA: &str = "openbox.worker.v1";

#[derive(Default)]
struct Shared {
    states: HashMap<String, &'static str>,
    cancel_requested: HashSet<String>,
}

struct Worker {
    environment_id: String,
    roots: Vec<PathBuf>,
    out: Mutex<std::io::Stdout>,
    shared: Mutex<Shared>,
}

fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<_> = m.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&m[*k])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn descriptors() -> Vec<Value> {
    #[allow(unused_mut)]
    let mut tools = vec![json!({
        "name": "file_sha256",
        "description": "Return the SHA-256 and size in bytes of a regular file inside the workspace.",
        "input_schema": {"type":"object","additionalProperties":false,"required":["path"],
            "properties":{"path":{"type":"string","description":"Absolute path inside the workspace"}}},
        "result_schema": {"type":"object","additionalProperties":false,"required":["path","sha256","size"],
            "properties":{"path":{"type":"string"},"sha256":{"type":"string"},"size":{"type":"integer"}}},
        "effect_class": "read",
        "host_services": ["workspace"],
    })];
    #[cfg(feature = "test-tools")]
    tools.push(json!({
        "name": "test_block",
        "description": "Test-only: run /bin/sleep 600 in its own group and wait.",
        "input_schema": {"type":"object","additionalProperties":false,"properties":{"pid_file":{"type":"string"}}},
        "result_schema": {"type":"object"},
        "effect_class": "exec",
        "host_services": [],
    }));
    tools
}

type ToolResult = Result<Value, (&'static str, String)>;

impl Worker {
    fn send(&self, mut v: Value) {
        v["schema"] = json!(SCHEMA);
        let line = format!("{v}\n");
        let mut out = self.out.lock().unwrap();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    }

    fn outcome(
        &self,
        id: &str,
        status: &str,
        result: Option<Value>,
        error: Option<(&str, String)>,
    ) {
        let digest = result
            .as_ref()
            .map(|r| hex(&Sha256::digest(canonical(r).as_bytes())));
        self.send(json!({
            "type": "outcome",
            "invocation_id": id,
            "status": status,
            "result": result,
            "error": error.map(|(c, m)| json!({"code": c, "message": m})),
            "result_sha256": digest,
            "artifact_refs": [],
        }));
    }

    fn resolve(&self, path: &str) -> Result<PathBuf, (&'static str, String)> {
        let p = Path::new(path);
        if !p.is_absolute() {
            return Err(("invalid_arguments", "path must be absolute".into()));
        }
        let real = p
            .canonicalize()
            .map_err(|e| ("invalid_arguments", format!("cannot resolve path: {e}")))?;
        if !self.roots.iter().any(|r| real.starts_with(r)) {
            return Err(("denied", "path is outside the workspace roots".into()));
        }
        Ok(real)
    }

    fn file_sha256(&self, args: &Value) -> ToolResult {
        let obj = args.as_object().ok_or((
            "invalid_arguments",
            "arguments must be an object".to_string(),
        ))?;
        if obj.keys().any(|k| k != "path") {
            return Err(("invalid_arguments", "unknown argument".into()));
        }
        let path = obj
            .get("path")
            .and_then(Value::as_str)
            .ok_or(("invalid_arguments", "path must be a string".to_string()))?;
        let real = self.resolve(path)?;
        let meta = std::fs::metadata(&real).map_err(|e| ("invalid_arguments", e.to_string()))?;
        if !meta.is_file() {
            return Err(("invalid_arguments", "not a regular file".into()));
        }
        let mut file = std::fs::File::open(&real).map_err(|e| ("internal", e.to_string()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65536];
        let mut size: u64 = 0;
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| ("internal", e.to_string()))?;
            if n == 0 {
                break;
            }
            size += n as u64;
            hasher.update(&buf[..n]);
        }
        Ok(json!({"path": real.to_string_lossy(), "sha256": hex(&hasher.finalize()), "size": size}))
    }

    #[cfg(feature = "test-tools")]
    fn test_block(&self, args: &Value) -> ToolResult {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("600")
            // Children never inherit the protocol pipes.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            // Stays in the worker's process group (see shutdown_on_eof).
            .spawn()
            .map_err(|e| ("internal", e.to_string()))?;
        if let Some(f) = args.get("pid_file").and_then(Value::as_str) {
            let _ = std::fs::write(f, format!("{} {}\n", std::process::id(), child.id()));
        }
        let status = child.wait().map_err(|e| ("internal", e.to_string()))?;
        Ok(json!({"exit": status.code()}))
    }

    fn run_tool(&self, tool: &str, args: &Value) -> ToolResult {
        match tool {
            "file_sha256" => self.file_sha256(args),
            #[cfg(feature = "test-tools")]
            "test_block" => self.test_block(args),
            _ => Err(("unavailable", "unknown tool".into())),
        }
    }

    fn executor(self: Arc<Self>, jobs: mpsc::Receiver<Value>) {
        for msg in jobs {
            let id = msg["invocation_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let cancelled = {
                let mut s = self.shared.lock().unwrap();
                if s.cancel_requested.contains(&id) {
                    s.states.insert(id.clone(), "cancelled");
                    true
                } else {
                    s.states.insert(id.clone(), "running");
                    false
                }
            };
            if cancelled {
                self.outcome(
                    &id,
                    "cancelled",
                    None,
                    Some(("cancelled", "cancelled before start".into())),
                );
                continue;
            }
            let res = self.run_tool(msg["tool"].as_str().unwrap_or_default(), &msg["arguments"]);
            let status = if res.is_ok() { "completed" } else { "failed" };
            self.shared
                .lock()
                .unwrap()
                .states
                .insert(id.clone(), status);
            match res {
                Ok(v) => self.outcome(&id, status, Some(v), None),
                Err(e) => self.outcome(&id, status, None, Some(e)),
            }
        }
    }

    fn describe(&self) {
        let exe = std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.send(json!({
            "type": "describe_result",
            "environment_id": self.environment_id,
            "tools": descriptors(),
            "process": {"pid": std::process::id(), "executable": exe},
        }));
    }

    fn handle(&self, msg: Value, jobs: &mpsc::Sender<Value>) {
        if msg["schema"] != SCHEMA {
            self.send(json!({"type":"fatal","message":"unexpected schema"}));
            return;
        }
        let id = msg["invocation_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        match msg["type"].as_str().unwrap_or_default() {
            "describe" => self.describe(),
            "invoke" => {
                if id.is_empty() {
                    self.send(json!({"type":"fatal","message":"invoke without invocation_id"}));
                    return;
                }
                let duplicate = {
                    let mut s = self.shared.lock().unwrap();
                    if s.states.contains_key(&id) {
                        true
                    } else {
                        s.states.insert(id.clone(), "queued");
                        false
                    }
                };
                if duplicate {
                    // The Host never re-sends an invocation; a duplicate is refused, not re-run.
                    self.outcome(
                        &id,
                        "failed",
                        None,
                        Some(("invalid_arguments", "duplicate invocation_id".into())),
                    );
                    return;
                }
                let known = descriptors().iter().any(|d| d["name"] == msg["tool"]);
                if !known {
                    self.shared
                        .lock()
                        .unwrap()
                        .states
                        .insert(id.clone(), "failed");
                    self.outcome(
                        &id,
                        "failed",
                        None,
                        Some(("unavailable", "unknown tool".into())),
                    );
                    return;
                }
                let _ = jobs.send(msg);
            }
            "cancel" => {
                self.shared.lock().unwrap().cancel_requested.insert(id);
            }
            "query" => {
                let state = match self.shared.lock().unwrap().states.get(&id).copied() {
                    Some("queued") => "running",
                    Some(s) => s,
                    None => "unknown_to_worker",
                };
                self.send(json!({"type":"query_result","invocation_id":id,"state":state}));
            }
            other => self.send(
                json!({"type":"fatal","message":format!("unsupported message type {other:?}")}),
            ),
        }
    }

    /// The Host started this worker as its own process group and tool children
    /// stay in it, so killing the group ends every tool child and the worker.
    fn shutdown_on_eof(&self) -> ! {
        let _ = self.out.lock().unwrap().flush();
        // Only when this worker leads its own group (as the Host starts it);
        // never signal a group this worker merely belongs to.
        // SAFETY: plain syscalls on this process's own group.
        unsafe {
            let group = getpgrp();
            if group == std::process::id() as i32 {
                kill_group(group);
            }
        }
        std::process::exit(0);
    }
}

unsafe extern "C" {
    fn killpg(pgrp: i32, sig: i32) -> i32;
    fn getpgrp() -> i32;
}
unsafe fn kill_group(g: i32) {
    // SIGKILL = 9 on macOS and Linux.
    unsafe {
        killpg(g, 9);
    }
}

fn main() {
    let mut roots = Vec::new();
    let mut environment_id = "env.rust.core".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--workspace-root" => match args
                .next()
                .map(PathBuf::from)
                .and_then(|p| p.canonicalize().ok())
            {
                Some(p) => roots.push(p),
                None => {
                    eprintln!("invalid --workspace-root");
                    std::process::exit(2);
                }
            },
            "--environment-id" => environment_id = args.next().unwrap_or_default(),
            _ => {
                eprintln!("unknown argument {a}");
                std::process::exit(2);
            }
        }
    }
    if roots.is_empty() {
        eprintln!("--workspace-root is required");
        std::process::exit(2);
    }
    let worker = Arc::new(Worker {
        environment_id,
        roots,
        out: Mutex::new(std::io::stdout()),
        shared: Mutex::new(Shared::default()),
    });
    let (tx, rx) = mpsc::channel();
    let exec = worker.clone();
    std::thread::Builder::new()
        .name("openbox-tool-executor".into())
        .spawn(move || exec.executor(rx))
        .expect("spawn executor");
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => worker.shutdown_on_eof(),
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(v) if v.is_object() => worker.handle(v, &tx),
            _ => worker.send(json!({"type":"fatal","message":"invalid JSON line"})),
        }
    }
}
