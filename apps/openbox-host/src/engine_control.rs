//! Explicitly opted-in, supervised offline retained sessions; prompts unavailable.
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Mutex, watch},
    time::timeout,
};

#[derive(Clone)]
pub(super) struct Config {
    pub vfkit: PathBuf,
    pub iso: PathBuf,
    pub assets: PathBuf,
}
#[derive(Clone)]
pub(super) struct Manager {
    inner: Arc<Mutex<Inner>>,
    epoch: String,
    config: Config,
}
struct Inner {
    records: BTreeMap<String, Record>,
    shutting_down: bool,
}
struct Record {
    operation: Operation,
    cancel: watch::Sender<bool>,
}
#[derive(Clone, Serialize)]
struct Operation {
    attempt_id: String,
    request_key: String,
    engine: Engine,
    state: &'static str,
    resident_session: bool,
    prompt_available: bool,
    status_revision: u64,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Engine {
    Codex,
    Claude,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    major: u16,
    minor: u16,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    version: Version,
    request_id: String,
    command: EngineCommand,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum EngineCommand {
    #[serde(rename = "start_engine_session")]
    Start {
        epoch: String,
        request_key: String,
        engine: Engine,
    },
    #[serde(rename = "query_engine_session")]
    Query { epoch: String, request_key: String },
    #[serde(rename = "stop_engine_session")]
    Stop { epoch: String, request_key: String },
}
#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum WorkerFrame {
    Ready {
        engine: Engine,
        session: String,
        retained: bool,
        initrd_sha256: String,
        lease_seconds: u64,
    },
    AuthRequired {
        engine: Engine,
        retained: bool,
        vm: String,
        group: String,
        initrd_sha256: String,
    },
    Status {
        id: u64,
        adapter: String,
        vm: String,
    },
    Closed {
        id: u64,
        vm: String,
        group: String,
    },
}
fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
async fn read_frame<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    duration: Duration,
) -> Result<WorkerFrame, ()> {
    let mut line = Vec::new();
    let size = timeout(duration, reader.read_until(b'\n', &mut line))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    if size == 0 || size > 4096 || !line.ends_with(b"\n") {
        return Err(());
    }
    serde_json::from_slice(&line).map_err(|_| ())
}
async fn exchange<W: tokio::io::AsyncWrite + Unpin, R: tokio::io::AsyncBufRead + Unpin>(
    writer: &mut W,
    reader: &mut R,
    id: u64,
    op: &str,
) -> Result<WorkerFrame, ()> {
    let line = format!("{{\"id\":{id},\"op\":\"{op}\"}}\n");
    timeout(Duration::from_secs(5), writer.write_all(line.as_bytes()))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    timeout(Duration::from_secs(5), writer.flush())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    read_frame(reader, Duration::from_secs(6)).await
}
async fn clean_exit<R: tokio::io::AsyncBufRead + Unpin>(
    child: &mut tokio::process::Child,
    reader: &mut R,
) -> bool {
    let status = timeout(Duration::from_secs(5), child.wait()).await;
    if !matches!(status,Ok(Ok(s)) if s.success()) {
        return false;
    }
    let mut extra = Vec::new();
    matches!(
        timeout(Duration::from_secs(3), reader.read_until(b'\n', &mut extra)).await,
        Ok(Ok(0))
    )
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}
fn error(status: StatusCode, code: &'static str) -> Response {
    (status,Json(serde_json::json!({"request_id":null,"error":{"code":code,"message":"engine control unavailable or invalid"}}))).into_response()
}
impl Manager {
    pub(super) fn new(epoch: String, config: Config) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                records: BTreeMap::new(),
                shutting_down: false,
            })),
            epoch,
            config,
        }
    }
    pub(super) async fn shutdown(&self) {
        {
            let mut inner = self.inner.lock().await;
            inner.shutting_down = true;
            for record in inner.records.values_mut() {
                if matches!(record.operation.state, "running" | "session_open") {
                    record.operation.state = "close_requested";
                    record.operation.resident_session = false;
                    record.cancel.send_replace(true);
                }
            }
        }
        let _ = timeout(Duration::from_secs(85), async {
            loop {
                if !self.inner.lock().await.records.values().any(|r| {
                    matches!(
                        r.operation.state,
                        "running" | "session_open" | "close_requested"
                    )
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
    }
    async fn execute(&self, request: Request) -> Response {
        if request.version.major != 1
            || request.version.minor != 0
            || !valid_id(&request.request_id)
        {
            return error(StatusCode::BAD_REQUEST, "InvalidRequest");
        }
        let (epoch, key) = match &request.command {
            EngineCommand::Start {
                epoch, request_key, ..
            }
            | EngineCommand::Query { epoch, request_key }
            | EngineCommand::Stop { epoch, request_key } => (epoch, request_key),
        };
        if epoch != &self.epoch {
            return error(StatusCode::CONFLICT, "ResumeUnavailable");
        }
        if !valid_id(key) {
            return error(StatusCode::BAD_REQUEST, "InvalidRequest");
        }
        let mut inner = self.inner.lock().await;
        let result = match &request.command {
            EngineCommand::Start { engine, .. } => {
                if let Some(record) = inner.records.get(key) {
                    if record.operation.engine != *engine {
                        return error(StatusCode::CONFLICT, "Conflict");
                    }
                    record.operation.clone()
                } else {
                    if inner.shutting_down {
                        return error(StatusCode::CONFLICT, "Unavailable");
                    }
                    if inner.records.values().any(|r| {
                        matches!(
                            r.operation.state,
                            "running" | "session_open" | "close_requested" | "unknown"
                        )
                    }) {
                        return error(StatusCode::TOO_MANY_REQUESTS, "ResourceExhausted");
                    }
                    if inner.records.len() >= 32 {
                        return error(StatusCode::TOO_MANY_REQUESTS, "ResourceExhausted");
                    }
                    let (cancel, receiver) = watch::channel(false);
                    let operation = Operation {
                        attempt_id: format!("attempt-{}", inner.records.len() + 1),
                        request_key: key.clone(),
                        engine: *engine,
                        state: "running",
                        resident_session: false,
                        prompt_available: false,
                        status_revision: 0,
                    };
                    inner.records.insert(
                        key.clone(),
                        Record {
                            operation: operation.clone(),
                            cancel,
                        },
                    );
                    let manager = self.clone();
                    let worker_key = key.clone();
                    let worker_engine = *engine;
                    tokio::spawn(async move {
                        manager.worker(worker_key, worker_engine, receiver).await;
                    });
                    operation
                }
            }
            EngineCommand::Query { .. } => match inner.records.get(key) {
                Some(record) => record.operation.clone(),
                None => return error(StatusCode::NOT_FOUND, "NotFound"),
            },
            EngineCommand::Stop { .. } => match inner.records.get_mut(key) {
                Some(record) => {
                    if matches!(record.operation.state, "running" | "session_open") {
                        record.operation.state = "close_requested";
                        record.operation.resident_session = false;
                        record.cancel.send_replace(true);
                    }
                    record.operation.clone()
                }
                None => return error(StatusCode::NOT_FOUND, "NotFound"),
            },
        };
        Json(serde_json::json!({"request_id":request.request_id,"result":result})).into_response()
    }
    async fn worker(&self, key: String, engine: Engine, mut cancel: watch::Receiver<bool>) {
        let result = self.run_worker(&key, engine, &mut cancel).await;
        let mut inner = self.inner.lock().await;
        if let Some(record) = inner.records.get_mut(&key) {
            record.operation.state = result;
            record.operation.resident_session = false;
        }
    }
    async fn run_worker(
        &self,
        key: &str,
        engine: Engine,
        cancel: &mut watch::Receiver<bool>,
    ) -> &'static str {
        if *cancel.borrow() {
            return "unknown";
        }
        let temp = match tempfile::Builder::new()
            .prefix("openbox-host-engine-")
            .tempdir_in("/private/tmp")
        {
            Ok(t) => t,
            Err(_) => return "unknown",
        };
        let script = temp.path().join("retained_worker.py");
        for (name, content) in [
            (
                "retained_worker.py",
                &include_bytes!("../../openbox-box-probe/retained_worker.py")[..],
            ),
            (
                "engine_readiness.py",
                &include_bytes!("../../openbox-box-probe/engine_readiness.py")[..],
            ),
            (
                "lab.py",
                &include_bytes!("../../openbox-box-probe/lab.py")[..],
            ),
        ] {
            if std::fs::write(temp.path().join(name), content).is_err() {
                return "unknown";
            }
        }
        if *cancel.borrow() {
            return "unknown";
        }
        let label = match engine {
            Engine::Codex => "codex",
            Engine::Claude => "claude",
        };
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-E", "-S", "-B"])
            .arg(&script)
            .arg("--vfkit")
            .arg(&self.config.vfkit)
            .arg("--iso")
            .arg(&self.config.iso)
            .arg("--assets")
            .arg(&self.config.assets)
            .arg("--engine")
            .arg(label)
            .env_clear()
            .env("HOME", temp.path())
            .env("TMPDIR", temp.path())
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return "unknown",
        };
        let Some(pid) = child.id() else {
            return "unknown";
        };
        let Some(mut stdin) = child.stdin.take() else {
            return "unknown";
        };
        let Some(stdout) = child.stdout.take() else {
            return "unknown";
        };
        let mut reader = BufReader::new(stdout.take(65537));
        let startup = tokio::select! { biased;
            _=cancel.changed()=>None,
            frame=read_frame(&mut reader, Duration::from_secs(150))=>frame.ok(),
        };
        let mut outcome = "unknown";
        match startup {
            Some(WorkerFrame::AuthRequired {
                engine: returned,
                retained: false,
                vm,
                group,
                initrd_sha256,
            }) if engine == Engine::Codex
                && returned == engine
                && vm == "exited"
                && group == "gone"
                && valid_digest(&initrd_sha256) =>
            {
                if clean_exit(&mut child, &mut reader).await {
                    outcome = "auth_required";
                }
            }
            Some(WorkerFrame::Ready {
                engine: returned,
                session,
                retained: true,
                initrd_sha256,
                lease_seconds,
            }) if engine == Engine::Claude
                && returned == engine
                && session == "SessionOpened"
                && valid_digest(&initrd_sha256)
                && lease_seconds == 120 =>
            {
                let mut id = 1_u64;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
                loop {
                    if *cancel.borrow() || tokio::time::Instant::now() >= deadline {
                        {
                            let mut inner = self.inner.lock().await;
                            if let Some(record) = inner.records.get_mut(key)
                                && matches!(record.operation.state, "running" | "session_open")
                            {
                                record.operation.state = "close_requested";
                                record.operation.resident_session = false;
                            }
                        }
                        if exchange(&mut stdin,&mut reader,id,"close").await.is_ok_and(|f| matches!(f,WorkerFrame::Closed {id: got, ref vm, ref group} if got==id && vm=="exited" && group=="gone")) && clean_exit(&mut child,&mut reader).await { outcome="closed"; }
                        break;
                    }
                    let status = exchange(&mut stdin, &mut reader, id, "status").await;
                    if !status.is_ok_and(|f| matches!(f,WorkerFrame::Status {id: got, ref adapter, ref vm} if got==id && adapter=="alive" && vm=="alive")) { break; }
                    {
                        let mut inner = self.inner.lock().await;
                        if let Some(record) = inner.records.get_mut(key) {
                            record.operation.status_revision += 1;
                            if record.operation.state == "running" {
                                record.operation.state = "session_open";
                                record.operation.resident_session = true;
                            }
                        }
                    }
                    id += 1;
                    tokio::select! { _=cancel.changed()=>{}, _=tokio::time::sleep(Duration::from_secs(5))=>{} }
                }
            }
            _ => {}
        }
        if outcome == "unknown" && child.try_wait().ok().flatten().is_none() {
            terminate(pid);
            if timeout(Duration::from_secs(30), child.wait())
                .await
                .is_err()
            {
                let _ = child.start_kill();
                let _ = timeout(Duration::from_secs(5), child.wait()).await;
            }
        }
        outcome
    }
}
pub(super) async fn control(manager: Option<Manager>, request: Request) -> Response {
    match manager {
        Some(manager) => manager.execute(request).await,
        None => error(StatusCode::NOT_FOUND, "NotFound"),
    }
}

#[cfg(unix)]
fn terminate(pid: u32) {
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
}
#[cfg(not(unix))]
fn terminate(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(command: serde_json::Value) -> Request {
        serde_json::from_value(
            serde_json::json!({"version":{"major":1,"minor":0},"request_id":"r","command":command}),
        )
        .unwrap()
    }
    async fn body(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }
    #[tokio::test]
    async fn frames_reject_malformed_duplicate_and_unmatched_shapes() {
        for raw in [
            r#"{"event":"status","id":1,"id":2,"adapter":"alive","vm":"alive"}"#,
            r#"{"event":"closed","id":1,"vm":"exited","group":"gone","extra":true}"#,
            r#"{"event":"status","id":1,"adapter":"alive"}"#,
        ] {
            assert!(serde_json::from_str::<WorkerFrame>(raw).is_err());
        }
        let mut bytes = tokio::io::BufReader::new(&b"{bad}\n"[..]);
        assert!(
            read_frame(&mut bytes, Duration::from_secs(1))
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn invalid_paths_settle_unknown_and_keep_original_attempt() {
        let config = Config {
            vfkit: "/missing".into(),
            iso: "/missing".into(),
            assets: "/missing".into(),
        };
        let manager = Manager::new("epoch".into(), config);
        let start = serde_json::json!({"type":"start_engine_session","epoch":"epoch","request_key":"key","engine":"claude"});
        let (_, first) = body(manager.execute(request(start.clone())).await).await;
        for _ in 0..500 {
            if manager.inner.lock().await.records["key"].operation.state == "unknown" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (_,query)=body(manager.execute(request(serde_json::json!({"type":"query_engine_session","epoch":"epoch","request_key":"key"}))).await).await;
        assert_eq!(query["result"]["state"], "unknown");
        assert_eq!(query["result"]["attempt_id"], first["result"]["attempt_id"]);
        let (_, replay) = body(manager.execute(request(start)).await).await;
        assert_eq!(replay["result"], query["result"]);
        let (status, _) = body(manager.execute(request(serde_json::json!({"type":"start_engine_session","epoch":"epoch","request_key":"new-key","engine":"claude"}))).await).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status,_)=body(manager.execute(request(serde_json::json!({"type":"start_engine_session","epoch":"epoch","request_key":"key","engine":"codex"}))).await).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status,_)=body(manager.execute(request(serde_json::json!({"type":"query_engine_session","epoch":"previous","request_key":"key"}))).await).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}
