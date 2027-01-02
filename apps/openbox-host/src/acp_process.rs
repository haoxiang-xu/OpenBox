//! Offline-only, pinned ACP subprocess transport. This is not a Box sandbox.
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc, oneshot},
    time::timeout,
};

const LIMIT: usize = 1_048_576;
const PROFILE: &str = "(version 1) (allow default) (deny network*) (allow network-outbound (remote ip \"localhost:*\"))";

#[derive(Clone)]
pub struct ProcessConfig {
    pub engine: String,
    pub assets: PathBuf,
    pub node: Option<PathBuf>,
    pub private_root: PathBuf,
    pub model_port: u16,
    pub official: bool,
    pub official_chat: bool,
    pub pupu_chat: bool,
    pub owned_broker: bool,
}
#[derive(Debug)]
pub enum Inbound {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Closed(String),
    Barrier(oneshot::Sender<()>),
}
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;
pub struct Process {
    pub capabilities: Value,
    /// Identity verified before this process could receive any prompt:
    /// pinned digests of every asset (checked before spawn) and the ACP
    /// handshake (checked at initialize). Never a self-reported version alone.
    pub runtime: Value,
    official: bool,
    official_chat: bool,
    pub pid: u32,
    stdin: Arc<Mutex<ChildStdin>>,
    child: Mutex<Child>,
    pending: Pending,
    server_ids: Arc<Mutex<HashSet<String>>>,
    next: AtomicU64,
    stopped: AtomicBool,
    /// Set when a frame could not be written in time: the frame may be
    /// partly in the pipe, so the connection is never used again.
    broken: AtomicBool,
}
/// How long one frame may take to reach the adapter's stdin, including the
/// wait for the writer lock. Past it the outcome is unknown.
#[cfg(not(test))]
pub(crate) const WRITE_DEADLINE: Duration = Duration::from_secs(10);
#[cfg(test)]
pub(crate) const WRITE_DEADLINE: Duration = Duration::from_secs(1);

/// Stable refusal codes for the pre-dispatch gate (plan H3, §5.2).
pub const RUNTIME_IDENTITY_MISMATCH: &str = "OPENBOX_RUNTIME_IDENTITY_MISMATCH";
pub const PROTOCOL_UNSUPPORTED: &str = "OPENBOX_PROTOCOL_UNSUPPORTED";
/// The refusal code carried by a spawn error, if it is one of the gate codes.
pub fn gate_refusal(error: &str) -> Option<(&'static str, Vec<String>)> {
    if let Some(rest) = error.strip_prefix(RUNTIME_IDENTITY_MISMATCH) {
        let roles = rest
            .strip_prefix(':')
            .map(|r| vec![r.to_owned()])
            .unwrap_or_default();
        return Some((RUNTIME_IDENTITY_MISMATCH, roles));
    }
    if error.starts_with(PROTOCOL_UNSUPPORTED) {
        return Some((PROTOCOL_UNSUPPORTED, vec![]));
    }
    None
}
const CODEX_NODE_SHA256: &str = "ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a";
const CODEX_ADAPTER_SHA256: &str =
    "df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827";
const CODEX_CLI_SHA256: &str = "f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6";
const CLAUDE_ADAPTER_SHA256: &str =
    "bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9";
const CLAUDE_CLI_SHA256: &str = "4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7";
const CODEX_CODE_MODE_HOST_SHA256: &str =
    "0694f0e5c606a0015786cb94fb527b9526b4d892574cf5ba0e6bc7618cbc0d9d";
/// Fixed executable closure verified by `Process::spawn` for each engine. Cold
/// recovery binds a native session to exactly this closure; the values are the
/// same constants the spawn path checks, never a self-reported version string.
pub fn pinned_closure(engine: &str) -> Option<Value> {
    match engine {
        "codex" => Some(
            json!({"adapter":"@agentclientprotocol/codex-acp@2.12.1","adapter_sha256":CODEX_ADAPTER_SHA256,"cli":"codex@0.172.0","cli_sha256":CODEX_CLI_SHA256,"node_sha256":CODEX_NODE_SHA256,"code_mode_host_sha256":CODEX_CODE_MODE_HOST_SHA256}),
        ),
        "claude" => Some(
            json!({"adapter":"@agentclientprotocol/claude-agent-acp@0.113.0","adapter_sha256":CLAUDE_ADAPTER_SHA256,"cli":"claude","cli_sha256":CLAUDE_CLI_SHA256}),
        ),
        _ => None,
    }
}
/// Every pinned asset of an engine, as reported by the runtime identity read.
/// `launch` says how the asset is used: spawned by the Host itself, handed to
/// the adapter as the only permitted CLI path, or only allowed by the exec
/// sandbox (its launch is not observed by the Host).
fn pinned_components(engine: &str) -> Value {
    match engine {
        "codex" => json!([
            {"role":"runtime","name":"node","version":"24.18.0","sha256":CODEX_NODE_SHA256,"launch":"host_spawned"},
            {"role":"adapter","name":"@agentclientprotocol/codex-acp","version":"2.12.1","sha256":CODEX_ADAPTER_SHA256,"launch":"host_spawned"},
            {"role":"cli","name":"codex","version":"0.172.0","sha256":CODEX_CLI_SHA256,"launch":"pinned_path_for_adapter"},
            {"role":"helper","name":"codex-code-mode-host","version":"0.172.0","sha256":CODEX_CODE_MODE_HOST_SHA256,"launch":"sandbox_allowed_not_observed"}
        ]),
        "claude" => json!([
            {"role":"adapter","name":"@agentclientprotocol/claude-agent-acp","version":"0.113.0","sha256":CLAUDE_ADAPTER_SHA256,"launch":"host_spawned"},
            {"role":"cli","name":"claude","version":null,"sha256":CLAUDE_CLI_SHA256,"launch":"pinned_path_for_adapter"}
        ]),
        _ => Value::Null,
    }
}
/// The pre-dispatch handshake gate: the exact ACP protocol and the pinned
/// adapter identity. Anything else is `OPENBOX_PROTOCOL_UNSUPPORTED`.
fn initialize_accepted(engine: &str, v: &Value) -> bool {
    let (name, version) = if engine == "codex" {
        ("@agentclientprotocol/codex-acp", "2.12.1")
    } else {
        ("@agentclientprotocol/claude-agent-acp", "0.113.0")
    };
    v["protocolVersion"] == 1
        && v["agentInfo"]["version"] == version
        && v["agentInfo"]["name"] == name
        && v["agentCapabilities"].is_object()
}
fn private_dir(path: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "not an owned private directory: {}",
            path.display()
        ));
    }
    Ok(())
}
fn directory(path: &Path) -> Result<(), String> {
    match std::fs::create_dir(path) {
        Ok(()) => std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.to_string()),
    }
    private_dir(path)
}
/// `verify`, but any failure (missing file, link, unreadable, wrong digest) is
/// the stable identity-mismatch refusal naming only the role, never the bytes.
#[cfg(test)]
pub(crate) static TEST_PINS: std::sync::Mutex<Option<HashMap<String, String>>> =
    std::sync::Mutex::new(None);
async fn verify_pinned(path: &Path, digest: &str, role: &str) -> Result<(), String> {
    // Test target only: a local ACP stub is bound to an explicit test digest
    // and still goes through the same asset check. Release builds never
    // compile this and always use the pinned constants.
    #[cfg(test)]
    let test_digest = TEST_PINS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|pins| pins.get(role).cloned());
    #[cfg(test)]
    let digest = test_digest.as_deref().unwrap_or(digest);
    verify(path, digest)
        .await
        .map_err(|_| format!("{RUNTIME_IDENTITY_MISMATCH}:{role}"))
}
async fn verify(path: &Path, digest: &str) -> Result<(), String> {
    if !std::fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_file()
    {
        return Err("artifact is not a regular file".into());
    }
    let out = timeout(
        Duration::from_secs(30),
        Command::new("/usr/bin/shasum")
            .arg("-a")
            .arg("256")
            .arg(path)
            .env_clear()
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "digest timeout")?
    .map_err(|e| e.to_string())?;
    if !out.status.success()
        || String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .next()
            != Some(digest)
    {
        return Err(format!("artifact digest mismatch: {}", path.display()));
    }
    Ok(())
}
fn official_method_allowed(method: &str) -> bool {
    matches!(
        method,
        "initialize" | "auth/status" | "session/options" | "session/new"
    )
}
// The broker enforces a 300-second total call deadline. This only prevents the
// pinned Claude CLI's shorter default transport timeout from preempting it.
fn configure_owned_broker_timeout(
    cmd: &mut Command,
    pupu_chat: bool,
    official_chat: bool,
    engine: &str,
    owned_broker: bool,
) {
    if (pupu_chat || official_chat) && engine == "claude" && owned_broker {
        cmd.env("MCP_TOOL_TIMEOUT", "380000");
    }
}
/// Descriptor the spawn gate reads its go line from.
const SPAWN_GATE_FD: i32 = 3;
/// Waits for the Host's go line on descriptor 3, closes it, then execs the
/// adapter command given as the positional parameters.
const SPAWN_GATE_SCRIPT: &str =
    "IFS= read -r go <&3 && [ \"$go\" = 1 ] && exec 3<&- && exec \"$@\"; exit 125";
// The pinned Claude ACP adapter defines RequestError.authRequired as -32000.
pub(crate) const AUTH_REQUIRED: &str = "OPENBOX_AUTH_REQUIRED";

fn acp_response_error(claude_official_chat: bool, error: &Value) -> String {
    if claude_official_chat && error.get("code").and_then(Value::as_i64) == Some(-32000) {
        return AUTH_REQUIRED.into();
    }
    format!("ACP error: {error}")
}

impl Process {
    pub async fn spawn(config: ProcessConfig) -> Result<(Self, mpsc::Receiver<Inbound>), String> {
        Self::spawn_observed(config, None).await
    }
    /// Like `spawn`, and publishes the new process group ID to `group` as soon
    /// as the child exists, so a caller that drops this future mid-initialize
    /// can still verify that the (killed) group is gone.
    pub async fn spawn_observed(
        config: ProcessConfig,
        group: Option<&std::sync::Mutex<Option<u32>>>,
    ) -> Result<(Self, mpsc::Receiver<Inbound>), String> {
        Self::spawn_gated(config, group, None).await
    }
}
/// Step run by `spawn_gated` with the state it needs to confirm.
pub type GateStep<'a, T> =
    Box<dyn FnOnce(T) -> futures_util::future::BoxFuture<'a, Result<(), String>> + Send + 'a>;
/// Durable steps around a Builder spawn: `claim` runs after every check and
/// digest verification, right before the OS spawn (nothing is spawned unless
/// it succeeds); `durable` runs with the new process group ID before the
/// adapter is exec'd.
pub struct SpawnGate<'a> {
    pub claim: GateStep<'a, ()>,
    pub durable: GateStep<'a, u32>,
}
impl Process {
    /// Like `spawn_observed`; when `durable` is given, the adapter is not
    /// exec'd until `durable(pid)` has confirmed its own write. The child
    /// starts as `/bin/sh` waiting on a pipe whose only writer is this Host,
    /// and execs the adapter (same PID and process group) only after the go
    /// line. If the write is refused, or the Host dies first, the pipe closes
    /// without it and the child exits without ever running the adapter. So
    /// an adapter never runs while its process group is not durable.
    pub async fn spawn_gated(
        config: ProcessConfig,
        group: Option<&std::sync::Mutex<Option<u32>>>,
        gate: Option<SpawnGate<'_>>,
    ) -> Result<(Self, mpsc::Receiver<Inbound>), String> {
        let gated = gate.is_some();
        // `"$@"` keeps the program and its arguments as separate words.
        let launcher = |program: &Path| {
            if gated {
                let mut command = Command::new("/bin/sh");
                command
                    .arg("-c")
                    .arg(SPAWN_GATE_SCRIPT)
                    .arg("openbox-spawn-gate")
                    .arg(program);
                command
            } else {
                Command::new(program)
            }
        };
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("offline ACP requires macOS arm64".into());
        }
        if !config.assets.is_absolute()
            || !config.private_root.is_absolute()
            || (!config.official && config.model_port == 0)
        {
            return Err("invalid paths or port".into());
        }
        private_dir(&config.private_root)?;
        if !config.official {
            // Exercise the actual Seatbelt profile with this executable: a real
            // loopback listener must be reachable and external connect must be denied.
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| format!("network guard listener: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let guard = timeout(
                Duration::from_secs(5),
                Command::new("/usr/bin/sandbox-exec")
                    .args(["-p", PROFILE])
                    .arg(executable)
                    .arg("--offline-network-guard")
                    .arg(port.to_string())
                    .env_clear()
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .map_err(|_| "network guard timeout")?
            .map_err(|e| e.to_string())?;
            if !guard.status.success() {
                return Err("network guard failed".into());
            }
        }
        let assets = std::fs::canonicalize(&config.assets)
            .map_err(|_| format!("{RUNTIME_IDENTITY_MISMATCH}:adapter"))?;
        let home = config.private_root.join(if config.engine == "claude" {
            "claude-home"
        } else {
            "home"
        });
        directory(&home)?;
        let (program, args, cli) = match config.engine.as_str() {
            "codex" => {
                let node = config.node.ok_or("missing Node")?;
                if !node.is_absolute() {
                    return Err("Node path must be absolute".into());
                }
                let node = std::fs::canonicalize(node)
                    .map_err(|_| format!("{RUNTIME_IDENTITY_MISMATCH}:runtime"))?;
                let a = assets.join("codex-acp-v2.12.1/dist/index.js");
                let c = assets.join("codex-v0.172.0/codex-aarch64-apple-darwin");
                verify_pinned(&node, CODEX_NODE_SHA256, "runtime").await?;
                verify_pinned(&a, CODEX_ADAPTER_SHA256, "adapter").await?;
                verify_pinned(&c, CODEX_CLI_SHA256, "cli").await?;
                (node, vec![a], c)
            }
            "claude" => {
                if config.node.is_some() {
                    return Err("Claude does not use Node".into());
                }
                let a = assets.join("claude-v0.113.0/claude-agent-acp");
                let c = assets.join("claude-v0.113.0/claude");
                verify_pinned(&a, CLAUDE_ADAPTER_SHA256, "adapter").await?;
                verify_pinned(&c, CLAUDE_CLI_SHA256, "cli").await?;
                (a, vec![], c)
            }
            _ => return Err("unknown engine".into()),
        };
        let code_mode_host = if config.engine == "codex" {
            let host = assets.join("codex-v0.172.0/codex-code-mode-host");
            verify_pinned(&host, CODEX_CODE_MODE_HOST_SHA256, "helper").await?;
            Some(host)
        } else {
            None
        };
        if config.engine == "codex" && !config.official {
            let path = home.join("config.toml");
            let mut contents = format!(
                "model_provider = \"fixture\"\nmodel = \"fixture\"\n[model_providers.fixture]\nname = \"offline fixture\"\nbase_url = \"http://127.0.0.1:{}/v1\"\nwire_api = \"responses\"\nrequires_openai_auth = false\n",
                config.model_port
            );
            // Only the isolated loopback fixture may supply a synthetic model catalog.
            let fixture_catalog = home.join("fixture-model-catalog.json");
            if config.pupu_chat && fixture_catalog.exists() {
                let info =
                    std::fs::symlink_metadata(&fixture_catalog).map_err(|e| e.to_string())?;
                if !info.is_file() || info.file_type().is_symlink() {
                    return Err("invalid fixture catalog".into());
                }
                let catalog = std::fs::canonicalize(&fixture_catalog).map_err(|e| e.to_string())?;
                let encoded =
                    serde_json::to_string(catalog.to_str().ok_or("invalid fixture catalog")?)
                        .map_err(|e| e.to_string())?;
                contents = format!("model_catalog_json = {encoded}\n{contents}");
            }
            // Configuration is generated from a literal loopback origin; never follow a link.
            if path.exists()
                && std::fs::symlink_metadata(&path)
                    .map_err(|e| e.to_string())?
                    .file_type()
                    .is_symlink()
            {
                return Err("config symlink".into());
            }
            std::fs::write(path, contents).map_err(|e| e.to_string())?;
        }
        let mut cmd = if (config.official_chat && config.engine == "codex") || config.pupu_chat {
            // Permit only the pinned adapter runtime and pinned Codex binary to exec.
            // This blocks shell/child commands but is not a filesystem or network sandbox.
            let quote = |p: &Path| -> Result<String, String> {
                let s = p.to_str().ok_or("non-UTF8 executable path")?;
                if s.chars().any(char::is_control) {
                    return Err("invalid executable path".into());
                }
                Ok(s.replace('\\', "\\\\").replace('"', "\\\""))
            };
            let helper = code_mode_host
                .as_ref()
                .map(|p| quote(p).map(|p| format!(" (literal \"{p}\")")))
                .transpose()?
                .unwrap_or_default();
            let profile = format!(
                "(version 1) (allow default) (deny process-exec) (allow process-exec (literal \"{}\") (literal \"{}\"){} )",
                quote(&program)?,
                quote(&cli)?,
                helper
            );
            let profile = if config.pupu_chat {
                format!(
                    "{profile} (deny network*) (allow network-outbound (remote ip \"localhost:*\"))"
                )
            } else {
                profile
            };
            let mut command = launcher(Path::new("/usr/bin/sandbox-exec"));
            command.arg("-p").arg(profile).arg(&program);
            command
        } else if config.official {
            launcher(&program)
        } else {
            let mut command = launcher(Path::new("/usr/bin/sandbox-exec"));
            command.arg("-p").arg(PROFILE).arg(&program);
            command
        };
        cmd.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("TMPDIR", &config.private_root)
            .env("DISABLE_UPDATES", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        if config.engine == "codex" {
            cmd.env("CODEX_HOME", &home).env("CODEX_PATH", cli);
            if config.official_chat || config.pupu_chat {
                cmd.env(
                    "CODEX_CONFIG",
                    json!({"features":{"default_mode_request_user_input":true}}).to_string(),
                );
            }
        } else if config.official {
            let config_dir = home.join(".claude");
            directory(&config_dir)?;
            cmd.env("CLAUDE_CONFIG_DIR", config_dir)
                .env("CFFIXED_USER_HOME", &home);
        } else {
            cmd.env(
                "ANTHROPIC_BASE_URL",
                format!("http://127.0.0.1:{}", config.model_port),
            )
            .env("ANTHROPIC_API_KEY", "offline-test-placeholder")
            .env("DISABLE_TELEMETRY", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        configure_owned_broker_timeout(
            &mut cmd,
            config.pupu_chat,
            config.official_chat,
            &config.engine,
            config.owned_broker,
        );
        let gate_fds = if gated {
            let mut fds = [0i32; 2];
            // SAFETY: plain pipe(2); both ends are owned at once, so they are
            // closed on every path, including a start dropped mid-await.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Err(format!("spawn gate: {}", std::io::Error::last_os_error()));
            }
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            let (read_end, write_end) =
                unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
            let (read_fd, write_fd) = (read_end.as_raw_fd(), write_end.as_raw_fd());
            unsafe {
                // Both ends must be close-on-exec before any spawn: a pipe end
                // inherited elsewhere could hold the gate open.
                if libc::fcntl(read_fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0
                    || libc::fcntl(write_fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0
                {
                    return Err(format!("spawn gate: {}", std::io::Error::last_os_error()));
                }
                // SAFETY: only dup2 runs in the child, and it does not block:
                // the child sees the read end as descriptor 3 and nothing else.
                cmd.pre_exec(move || {
                    if read_fd == SPAWN_GATE_FD {
                        // dup2 onto itself keeps close-on-exec: clear it.
                        if libc::fcntl(read_fd, libc::F_SETFD, 0) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    } else if libc::dup2(read_fd, SPAWN_GATE_FD) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            Some((read_end, write_end))
        } else {
            None
        };
        let (gate, durable) = match (gate_fds, gate) {
            (gate_fds, Some(SpawnGate { claim, durable })) => {
                // Last step before the OS spawn, after the pipe is ready.
                claim(()).await?;
                (gate_fds, Some(durable))
            }
            (gate_fds, None) => (gate_fds, None),
        };
        let spawned = cmd.spawn();
        // The Host keeps only the write end.
        let gate = gate.map(|(read_end, write_end)| {
            drop(read_end);
            write_end
        });
        let mut child = spawned.map_err(|e| e.to_string())?;
        let pid = child.id().ok_or("missing PID")?;
        if let Some(group) = group {
            *group.lock().expect("process group sink") = Some(pid);
        }
        if let (Some(write_end), Some(durable)) = (gate, durable) {
            let confirmed = durable(pid).await;
            let released = confirmed.is_ok()
                && unsafe {
                    libc::write(
                        std::os::fd::AsRawFd::as_raw_fd(&write_end),
                        b"1\n".as_ptr().cast(),
                        2,
                    )
                } == 2;
            drop(write_end);
            if !released {
                // The gate exits on the closed pipe without running the adapter.
                let _ = child.kill().await;
                return Err(confirmed
                    .err()
                    .unwrap_or_else(|| "spawn gate release failed".into()));
            }
        }
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("missing stdin")?));
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let server_ids = Arc::new(Mutex::new(HashSet::new()));
        let (tx, rx) = mpsc::channel(256);
        let p = pending.clone();
        let ids = server_ids.clone();
        let claude_official_chat = config.official_chat && config.engine == "claude";
        tokio::spawn(async move {
            let mut seen_server_ids = HashSet::new();
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            let reason = loop {
                buf.clear();
                let n = match (&mut reader)
                    .take((LIMIT + 1) as u64)
                    .read_until(b'\n', &mut buf)
                    .await
                {
                    Ok(n) => n,
                    Err(e) => break e.to_string(),
                };
                if n == 0 {
                    break "ACP stdout closed".into();
                }
                if n > LIMIT || buf.last() != Some(&b'\n') {
                    break "ACP frame too large or incomplete".into();
                }
                let msg: Value = match serde_json::from_slice(&buf) {
                    Ok(v) => v,
                    Err(_) => break "invalid ACP JSON".into(),
                };
                if msg.get("jsonrpc") != Some(&json!("2.0")) {
                    break "invalid JSON-RPC version".into();
                }
                if let Some(method) = msg.get("method").and_then(Value::as_str) {
                    let params = msg.get("params").cloned().unwrap_or(json!({}));
                    let event = if let Some(id) = msg.get("id") {
                        if !(id.is_string() || id.is_number()) {
                            break "invalid request id".into();
                        }
                        let key = id.to_string();
                        if seen_server_ids.len() >= 65_536
                            || !seen_server_ids.insert(key.clone())
                            || !ids.lock().await.insert(key)
                        {
                            break "duplicate server request id".into();
                        }
                        Inbound::Request {
                            id: id.clone(),
                            method: method.into(),
                            params,
                        }
                    } else {
                        if method == "$/cancel_request"
                            && let Some(id) = params.get("requestId")
                        {
                            ids.lock().await.remove(&id.to_string());
                        }
                        Inbound::Notification {
                            method: method.into(),
                            params,
                        }
                    };
                    if tx.send(event).await.is_err() {
                        break "ACP receiver closed".into();
                    }
                } else {
                    let Some(id) = msg.get("id").and_then(Value::as_u64) else {
                        break "invalid response id".into();
                    };
                    let Some(waiter) = p.lock().await.remove(&id) else {
                        break "unexpected response id".into();
                    };
                    let result = if let Some(e) = msg.get("error") {
                        Err(acp_response_error(claude_official_chat, e))
                    } else if let Some(v) = msg.get("result") {
                        Ok(v.clone())
                    } else {
                        Err("missing ACP result".into())
                    };
                    if id != 1 {
                        let (barrier_tx, barrier_rx) = oneshot::channel();
                        if tx.send(Inbound::Barrier(barrier_tx)).await.is_err()
                            || barrier_rx.await.is_err()
                        {
                            let _ = waiter.send(Err("ACP event receiver closed".into()));
                            break "ACP event receiver closed".into();
                        }
                    }
                    let _ = waiter.send(result);
                }
            };
            for (_, waiter) in p.lock().await.drain() {
                let _ = waiter.send(Err(reason.clone()));
            }
            let _ = tx.send(Inbound::Closed(reason)).await;
        });
        let engine = config.engine.clone();
        let mut process = Self {
            capabilities: Value::Null,
            runtime: Value::Null,
            official: config.official,
            official_chat: config.official_chat,
            pid,
            stdin,
            child: Mutex::new(child),
            pending,
            server_ids,
            next: AtomicU64::new(1),
            stopped: AtomicBool::new(false),
            broken: AtomicBool::new(false),
        };
        let capabilities = if (config.official_chat || config.pupu_chat) && config.engine == "codex"
        {
            json!({"session":{"notices":{}},"elicitation":{"form":{}}})
        } else if config.official_chat || config.pupu_chat {
            json!({"elicitation":{"form":{}}})
        } else {
            json!({})
        };
        let init = process.request("initialize", json!({"protocolVersion":1,"clientCapabilities":capabilities,"clientInfo":{"name":"openbox-offline","version":"0.1"}})).await;
        match init {
            Ok(v) if initialize_accepted(&config.engine, &v) => {
                process.runtime = json!({
                    "engine": engine,
                    "components": pinned_components(&engine),
                    "protocol": {"acp": 1},
                    "agent": {"name": v["agentInfo"]["name"], "version": v["agentInfo"]["version"]},
                    "verified_at_unix_ms": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                });
                process.capabilities = v;
                Ok((process, rx))
            }
            Ok(v) => {
                let _ = process.shutdown().await;
                Err(format!(
                    "{PROTOCOL_UNSUPPORTED}: unexpected ACP initialize identity/capabilities: {v}"
                ))
            }
            Err(e) => {
                let _ = process.shutdown().await;
                Err(e)
            }
        }
    }
    async fn send(&self, value: Value) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        let limit = if value.get("method").and_then(Value::as_str) == Some("session/prompt") {
            12 * 1024 * 1024
        } else {
            LIMIT
        };
        if bytes.len() >= limit {
            return Err("ACP frame too large".into());
        }
        bytes.push(b'\n');
        let write = async {
            let mut stdin = self.stdin.lock().await;
            // Checked under the writer lock, so a write queued behind a
            // timed-out one never reuses the connection. The flag is set for
            // the duration of the write and cleared only once the whole frame
            // is flushed: a write cancelled by its deadline or failing midway
            // leaves it set.
            if self.broken.swap(true, Ordering::AcqRel) {
                return Err("ACP connection unusable".to_owned());
            }
            stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
            stdin.flush().await.map_err(|e| e.to_string())?;
            self.broken.store(false, Ordering::Release);
            Ok(())
        };
        match timeout(WRITE_DEADLINE, write).await {
            Ok(result) => result,
            // Possibly a partial frame in the pipe: the connection stays retired.
            Err(_) => Err("ACP write timed out; outcome unknown".into()),
        }
    }
    pub async fn request_metadata_model(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Value, String> {
        if !self.official
            || self.official_chat
            || session_id.is_empty()
            || config_id.is_empty()
            || value.is_empty()
            || session_id.len() > 256
            || config_id.len() > 256
            || value.len() > 256
        {
            return Err("invalid metadata model selection".into());
        }
        self.request_inner(
            "session/set_config_option",
            json!({"sessionId":session_id,"configId":config_id,"value":value}),
            true,
            None,
            None,
        )
        .await
    }
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.request_inner(method, params, false, None, None).await
    }
    /// Sends `session/prompt`. `written` fires once the write ends: `true`
    /// when the whole frame was handed to the adapter's stdin, `false` when
    /// the write failed or timed out (possibly a partial frame). It only ends
    /// the window in which a Stop can still prevent the write; it is never
    /// evidence that the adapter received the prompt.
    pub async fn request_prompt(
        &self,
        params: Value,
        waiting: Arc<AtomicBool>,
        written: Option<oneshot::Sender<bool>>,
    ) -> Result<Value, String> {
        self.request_inner("session/prompt", params, false, Some(waiting), written)
            .await
    }
    pub async fn cancel_session(&self, session_id: &str) -> Result<(), String> {
        self.send(
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session_id}}),
        )
        .await
    }
    async fn request_inner(
        &self,
        method: &str,
        params: Value,
        metadata_model: bool,
        waiting: Option<Arc<AtomicBool>>,
        written: Option<oneshot::Sender<bool>>,
    ) -> Result<Value, String> {
        if self.official
            && !self.official_chat
            && !official_method_allowed(method)
            && !(metadata_model && method == "session/set_config_option")
        {
            return Err("method unavailable in metadata-only mode".into());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if id == u64::MAX {
            return Err("request id exhausted".into());
        }
        let (tx, mut rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let sent = self
            .send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        if let Some(written) = written {
            let _ = written.send(sent.is_ok());
        }
        if let Err(e) = sent {
            self.pending.lock().await.remove(&id);
            return Err(e);
        }
        let mut active = Duration::ZERO;
        loop {
            let start = tokio::time::Instant::now();
            let paused = waiting.as_ref().is_some_and(|w| w.load(Ordering::Acquire));
            match timeout(Duration::from_millis(200), &mut rx).await {
                Ok(Ok(result)) => return result,
                Ok(Err(_)) => return Err("ACP connection closed".into()),
                Err(_) => {
                    if !paused && !waiting.as_ref().is_some_and(|w| w.load(Ordering::Acquire)) {
                        active += start.elapsed();
                    }
                    if active >= Duration::from_secs(120) {
                        self.pending.lock().await.remove(&id);
                        return Err("ACP request timed out; outcome unknown".into());
                    }
                }
            }
        }
    }
    pub async fn respond(&self, id: Value, result: Value) -> Result<(), String> {
        if !self.server_ids.lock().await.remove(&id.to_string()) {
            return Err("unknown or already answered server request".into());
        }
        self.send(json!({"jsonrpc":"2.0","id":id,"result":result}))
            .await
    }
    pub async fn shutdown(&self) -> Result<(), String> {
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGTERM);
        }
        let mut child = self.child.lock().await;
        if timeout(Duration::from_secs(5), child.wait()).await.is_err() {
            unsafe {
                libc::kill(-(self.pid as i32), libc::SIGKILL);
            }
            child.wait().await.map_err(|e| e.to_string())?;
        }
        // A completed foreground process does not establish descendant cleanup.
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGKILL);
        }
        for _ in 0..100 {
            let result = unsafe { libc::kill(-(self.pid as i32), 0) };
            if result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                self.stopped.store(true, Ordering::Release);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("owned process group cleanup unconfirmed".into())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Never leave a detached adapter or its owned descendants on drop.
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod official_method_tests {
    #[test]
    fn official_methods_exclude_prompt_and_authentication() {
        for method in [
            "session/prompt",
            "authenticate",
            "session/load",
            "session/set_config_option",
        ] {
            assert!(!super::official_method_allowed(method));
        }
        for method in [
            "initialize",
            "auth/status",
            "session/options",
            "session/new",
        ] {
            assert!(super::official_method_allowed(method));
        }
    }
}

#[cfg(test)]
mod initialize_gate_tests {
    use super::*;
    #[test]
    fn only_the_pinned_protocol_and_adapter_pass() {
        let ok = json!({"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.113.0"},"agentCapabilities":{}});
        assert!(initialize_accepted("claude", &ok));
        let mut v2 = ok.clone();
        v2["protocolVersion"] = json!(2);
        assert!(!initialize_accepted("claude", &v2));
        let mut other = ok.clone();
        other["agentInfo"]["version"] = json!("0.114.0");
        assert!(!initialize_accepted("claude", &other));
        assert!(!initialize_accepted("codex", &ok));
        let mut no_caps = ok;
        no_caps["agentCapabilities"] = Value::Null;
        assert!(!initialize_accepted("claude", &no_caps));
    }
}
#[cfg(test)]
mod broker_timeout_tests {
    use super::*;

    #[test]
    fn timeout_is_scoped_to_pupu_claude_owned_broker() {
        for (pupu, official_chat, engine, owned, expected) in [
            (true, false, "claude", true, Some("380000")),
            (false, true, "claude", true, Some("380000")),
            (true, false, "claude", false, None),
            (false, true, "claude", false, None),
            (false, false, "claude", true, None),
            (true, false, "codex", true, None),
            (false, true, "codex", true, None),
        ] {
            let config = ProcessConfig {
                engine: engine.into(),
                assets: PathBuf::new(),
                node: None,
                private_root: PathBuf::new(),
                model_port: 1,
                official: false,
                official_chat,
                pupu_chat: pupu,
                owned_broker: owned,
            };
            let mut command = Command::new("unused");
            command.env_clear();
            configure_owned_broker_timeout(
                &mut command,
                config.pupu_chat,
                config.official_chat,
                &config.engine,
                config.owned_broker,
            );
            let value = command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == "MCP_TOOL_TIMEOUT")
                .and_then(|(_, value)| value)
                .and_then(|value| value.to_str());
            assert_eq!(
                value, expected,
                "pupu={pupu}, official_chat={official_chat}, engine={engine}, owned={owned}"
            );
        }
    }
}

#[cfg(test)]
mod authentication_error_tests {
    use super::*;

    #[test]
    fn only_pinned_official_claude_error_code_is_authentication_required() {
        let auth = json!({"code":-32000,"message":"provider detail","data":{"private":"redacted"}});
        assert_eq!(acp_response_error(true, &auth), AUTH_REQUIRED);
        assert_ne!(acp_response_error(false, &auth), AUTH_REQUIRED);
        for error in [
            json!({"code":-32603,"message":"authentication_failed"}),
            json!({"code":"-32000"}),
            json!({"data":{"code":-32000}}),
        ] {
            assert_ne!(acp_response_error(true, &error), AUTH_REQUIRED);
        }
    }
}
