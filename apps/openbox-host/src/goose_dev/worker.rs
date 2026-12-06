//! Worker supervisor (SEQ-045). One worker process per environment per binding
//! generation, spoken to with `openbox.worker.v1` JSON lines.
//!
//! Lifecycle guarantees this module relies on:
//! - each worker is its own process group (`process_group(0)`), so Stop can
//!   signal the worker and anything it started;
//! - the Host owns the write end of the worker's stdin. Rust's process spawn on
//!   macOS uses `posix_spawn` with `POSIX_SPAWN_CLOEXEC_DEFAULT`, so no other
//!   child inherits that pipe; when the Host dies the kernel closes it and the
//!   worker's stdin watcher sees EOF (verified by the actual-worker evidence);
//! - a worker that dies with invocations in flight turns each of them into
//!   `Lost`, which the core records as `unknown` and never re-sends.

use super::env::{EnvError, FORBIDDEN_PYTHON_MODULES, ToolEnvironment, file_sha256};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, oneshot},
    time::timeout,
};

pub const SCHEMA: &str = "openbox.worker.v1";
const LINE_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum WorkerOutcome {
    /// The worker's own `outcome` message.
    Outcome(Value),
    /// The worker exited or its pipe broke before it answered.
    Lost(String),
}

pub struct WorkerSpec {
    pub record: ToolEnvironment,
    pub dir: PathBuf,
    pub workspace_roots: Vec<PathBuf>,
    /// Host-owned private directory used as HOME, TMPDIR and cwd of the worker.
    pub home: PathBuf,
    pub stderr_log: PathBuf,
    /// Test-only extra arguments (e.g. `--test-tools`). They change the descriptor
    /// set, so admission refuses such a worker unless the record was pinned with them.
    pub extra_args: Vec<String>,
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<WorkerOutcome>>>>;
type Queries = Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>;
type Describes = Arc<Mutex<Option<oneshot::Sender<Value>>>>;

pub struct Worker {
    pub environment_id: String,
    pub env_rev: String,
    pub pid: u32,
    pub describe: Value,
    stdin: Mutex<Option<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    pending: Pending,
    queries: Queries,
    describes: Describes,
    lost: Arc<AtomicBool>,
    record: ToolEnvironment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    Environment(EnvError),
    Spawn(String),
    Describe(String),
    Audit(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Environment(e) => write!(f, "{e}"),
            Self::Spawn(e) => write!(f, "worker spawn failed: {e}"),
            Self::Describe(e) => write!(f, "worker describe failed: {e}"),
            Self::Audit(e) => write!(f, "worker audit failed: {e}"),
        }
    }
}

fn line(mut v: Value) -> Vec<u8> {
    v["schema"] = json!(SCHEMA);
    let mut s = v.to_string().into_bytes();
    s.push(b'\n');
    s
}

/// Post-describe checks on the process the worker reports about itself.
fn audit(record: &ToolEnvironment, describe: &Value) -> Result<(), StartError> {
    let process = &describe["process"];
    let exe = process["executable"]
        .as_str()
        .ok_or_else(|| StartError::Audit("no executable reported".into()))?;
    let digest = file_sha256(Path::new(exe)).map_err(|e| StartError::Audit(e.to_string()))?;
    if digest != record.runtime.executable_sha256 {
        return Err(StartError::Audit(format!(
            "running executable {exe} does not match the pinned digest"
        )));
    }
    if record.language == "python" {
        let modules = process["modules"]
            .as_array()
            .ok_or_else(|| StartError::Audit("no module list".into()))?;
        for m in modules {
            let name = m["name"].as_str().unwrap_or_default();
            if FORBIDDEN_PYTHON_MODULES.contains(&name) {
                return Err(StartError::Audit(format!(
                    "forbidden module loaded: {name}"
                )));
            }
        }
    }
    Ok(())
}

impl Worker {
    pub async fn start(spec: WorkerSpec) -> Result<Arc<Self>, StartError> {
        spec.record
            .verify(&spec.dir)
            .map_err(StartError::Environment)?;
        let (program, base_args) = spec
            .record
            .entrypoint
            .split_first()
            .ok_or_else(|| StartError::Spawn("empty entrypoint".into()))?;
        std::fs::create_dir_all(&spec.home).map_err(|e| StartError::Spawn(e.to_string()))?;
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&spec.stderr_log)
            .map_err(|e| StartError::Spawn(e.to_string()))?;
        let mut cmd = Command::new(program);
        cmd.args(base_args);
        for root in &spec.workspace_roots {
            cmd.arg("--workspace-root").arg(root);
        }
        cmd.args(&spec.extra_args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &spec.home)
            .env("TMPDIR", &spec.home)
            .env("LC_ALL", "C.UTF-8")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONNOUSERSITE", "1")
            .current_dir(&spec.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr))
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| StartError::Spawn(e.to_string()))?;
        let pid = child
            .id()
            .ok_or_else(|| StartError::Spawn("no pid".into()))?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let mut reader = BufReader::new(stdout);
        stdin
            .write_all(&line(json!({"type":"describe"})))
            .await
            .map_err(|e| StartError::Describe(e.to_string()))?;
        let mut first = String::new();
        match timeout(Duration::from_secs(60), reader.read_line(&mut first)).await {
            Ok(Ok(n)) if n > 0 => {}
            _ => {
                let _ = child.start_kill();
                return Err(StartError::Describe("no describe_result".into()));
            }
        }
        let describe: Value =
            serde_json::from_str(first.trim()).map_err(|e| StartError::Describe(e.to_string()))?;
        let failure = if describe["schema"] != SCHEMA
            || describe["type"] != "describe_result"
            || describe["environment_id"] != spec.record.environment_id.as_str()
        {
            Some(StartError::Describe("unexpected describe_result".into()))
        } else {
            let tools = describe["tools"].as_array().cloned().unwrap_or_default();
            spec.record
                .check_descriptors(&tools)
                .map_err(StartError::Environment)
                .and_then(|()| audit(&spec.record, &describe))
                .err()
        };
        if let Some(e) = failure {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(e);
        }
        let pending: Pending = Arc::default();
        let queries: Queries = Arc::default();
        let describes: Describes = Arc::default();
        let lost = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(child));
        {
            // Exit monitor: a tool's child process can keep the worker's stdout
            // open after the worker died, so pipe EOF alone is not a death signal.
            let (pending, child, lost) = (pending.clone(), child.clone(), lost.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let exited = match child.lock().await.try_wait() {
                        Ok(Some(_)) | Err(_) => true,
                        Ok(None) => false,
                    };
                    if exited {
                        // Tool children stay in the worker's group; a worker that
                        // died (SIGKILL, crash) cannot clean them up itself, so
                        // the supervisor kills the group. The group ID cannot have
                        // been reused while any member is still alive. (If the group is
                        // already empty there is a theoretical window in which a new
                        // process could take the reaped PID as a group ID before this
                        // signal; the exit monitor polls every 100 ms.)
                        kill_group(pid as i32);
                        // Let the reader deliver any outcome the worker wrote
                        // before it died; only then is an unanswered call lost.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        lost.store(true, Ordering::Release);
                        for (_, tx) in pending.lock().await.drain() {
                            let _ = tx.send(WorkerOutcome::Lost("worker exited".into()));
                        }
                        return;
                    }
                }
            });
        }
        {
            let (pending, queries, lost) = (pending.clone(), queries.clone(), lost.clone());
            let describes = describes.clone();
            tokio::spawn(async move {
                let mut buf = String::new();
                loop {
                    buf.clear();
                    let n = reader.read_line(&mut buf).await.unwrap_or(0);
                    if n == 0 || buf.len() > LINE_LIMIT {
                        break;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(buf.trim()) else {
                        continue;
                    };
                    if v["schema"] != SCHEMA {
                        continue;
                    }
                    let id = v["invocation_id"].as_str().unwrap_or_default().to_owned();
                    match v["type"].as_str() {
                        Some("outcome") => {
                            if let Some(tx) = pending.lock().await.remove(&id) {
                                let _ = tx.send(WorkerOutcome::Outcome(v));
                            }
                        }
                        Some("describe_result") => {
                            if let Some(tx) = describes.lock().await.take() {
                                let _ = tx.send(v);
                            }
                        }
                        Some("query_result") => {
                            if let Some(tx) = queries.lock().await.remove(&id) {
                                let _ = tx.send(v["state"].as_str().unwrap_or("").to_owned());
                            }
                        }
                        _ => {}
                    }
                }
                lost.store(true, Ordering::Release);
                for (_, tx) in pending.lock().await.drain() {
                    let _ = tx.send(WorkerOutcome::Lost("worker exited".into()));
                }
                queries.lock().await.clear();
            });
        }
        Ok(Arc::new(Self {
            environment_id: spec.record.environment_id.clone(),
            env_rev: spec.record.revision.clone(),
            pid,
            describe,
            stdin: Mutex::new(Some(stdin)),
            child,
            pending,
            queries,
            describes,
            lost,
            record: spec.record,
        }))
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    async fn write(&self, v: Value) -> Result<(), String> {
        let mut stdin = self.stdin.lock().await;
        let pipe = stdin.as_mut().ok_or("worker stopped")?;
        pipe.write_all(&line(v)).await.map_err(|e| e.to_string())?;
        pipe.flush().await.map_err(|e| e.to_string())
    }

    /// Register the invocation, then send it. The returned receiver yields the
    /// worker's outcome or `Lost`.
    pub async fn invoke(&self, msg: Value) -> oneshot::Receiver<WorkerOutcome> {
        let id = msg["invocation_id"].as_str().unwrap_or_default().to_owned();
        let (tx, rx) = oneshot::channel();
        if self.is_lost() {
            let _ = tx.send(WorkerOutcome::Lost("worker exited".into()));
            return rx;
        }
        self.pending.lock().await.insert(id.clone(), tx);
        let mut m = msg;
        m["type"] = json!("invoke");
        if let Err(e) = self.write(m).await
            && let Some(tx) = self.pending.lock().await.remove(&id)
        {
            let _ = tx.send(WorkerOutcome::Lost(format!("send failed: {e}")));
        }
        rx
    }

    pub async fn cancel(&self, invocation_id: &str) {
        let _ = self
            .write(json!({"type":"cancel","invocation_id":invocation_id}))
            .await;
    }

    pub async fn query(&self, invocation_id: &str) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        self.queries
            .lock()
            .await
            .insert(invocation_id.to_owned(), tx);
        self.write(json!({"type":"query","invocation_id":invocation_id}))
            .await
            .ok()?;
        timeout(Duration::from_secs(5), rx).await.ok()?.ok()
    }

    /// Ask the worker to `describe` again and repeat the start-time audit, so a
    /// module imported lazily during a call is seen (run before an orderly stop).
    pub async fn reaudit(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        *self.describes.lock().await = Some(tx);
        self.write(json!({"type":"describe"})).await?;
        let v = timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| "no describe_result".to_string())?
            .map_err(|_| "worker gone".to_string())?;
        audit(&self.record, &v).map_err(|e| e.to_string())
    }

    /// Orderly stop: close stdin (EOF), wait, then SIGKILL the group; report
    /// `exited` only after the exit was observed.
    pub async fn stop(&self) -> &'static str {
        self.stdin.lock().await.take();
        let mut child = self.child.lock().await;
        if timeout(Duration::from_secs(3), child.wait()).await.is_ok() {
            kill_group(self.pid as i32);
            return "exited";
        }
        kill_group(self.pid as i32);
        match timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(_)) => "exited",
            _ => "unknown",
        }
    }
}

pub fn kill_group(pgid: i32) {
    // SAFETY: plain syscall; the group was created by this supervisor.
    unsafe {
        libc::killpg(pgid, libc::SIGKILL);
    }
}
