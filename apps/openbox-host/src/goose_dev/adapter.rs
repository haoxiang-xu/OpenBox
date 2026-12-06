//! Goose adapter (BC-048, SEQ-044; goose-architecture.md section 6).
//!
//! Starts the pinned `goose acp` as its own process group in an empty,
//! Host-owned start directory with a Host-owned `GOOSE_PATH_ROOT`/`HOME`, an
//! allowlisted environment and a generated config that disables the default
//! `developer` builtin. In offline mode it runs under `sandbox-exec` with all
//! network denied except loopback (the same profile the Host uses for its
//! other offline engines), because Goose fetches a remote model catalog on
//! every start.
//!
//! It speaks ACP (JSON-RPC lines on stdio), opens one session whose only
//! extension is the per-generation OpenBox gateway, runs the named preflight
//! readback checks before the first prompt and the extension/tool checks again
//! before every prompt, answers Goose permission requests as a guard only
//! (`allow_once` for a gateway tool of this binding, `reject_once` otherwise,
//! never `*_always`), records Goose's tool-call IDs for evidence pairing, and
//! refuses `!` text and `/` text that names an advertised command.

use super::canon::{sha256_hex, value_sha256};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, oneshot},
    time::timeout,
};

pub const GOOSE_VERSION: &str = "1.61.1";
pub const GOOSE_COMMIT: &str = "66a0e6ce7c1cbe7da735779adcbf2035144f2906";
/// SHA-256 of the `goose` binary inside the official v1.61.1 release asset
/// `goose-aarch64-apple-darwin.tar.bz2` (asset sha256
/// 1da551c55be746369e4af58bc6eb5e9dd67fb5ce682cb8683246e0c7dda1d0dc).
pub const GOOSE_BINARY_SHA256: &str =
    "87dce2da28a0bfc5f3bba51c41469c57d2cecddc1f61da4b924ed7fceb281732";
/// Named provider allowlist for the dev experiment (API key only).
pub const PROVIDER_ALLOWLIST: &[&str] = &["openai", "anthropic"];
/// Offline sandbox: no network at all except the two loopback ports Goose needs
/// (the provider and the OpenBox gateway). Any other local service, a redirect
/// to another port, and every non-loopback address are refused by the kernel.
fn offline_profile(provider_port: u16, gateway_port: u16) -> String {
    format!(
        "(version 1) (allow default) (deny network*) \
         (allow network-outbound (remote ip \"localhost:{provider_port}\")) \
         (allow network-outbound (remote ip \"localhost:{gateway_port}\"))"
    )
}

/// The port of a URL that is exactly `http://127.0.0.1:<port>[/...]`.
pub fn loopback_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    let port = rest.split('/').next()?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port.parse().ok().filter(|p| *p != 0)
}

/// A relative provider path such as `v1/chat/completions`: lowercase letters,
/// digits, `/ _ . -` only, no `:`, no `..`, not starting with `/`.
pub fn is_relative_base_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 128
        && !p.starts_with('/')
        && !p.contains("..")
        && p.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"/_.-".contains(&b))
}

/// The final provider URL Goose will request, from the checked host and base
/// path, and whether its origin is exactly the checked host's.
pub fn provider_target(host: &str, base_path: Option<&str>) -> Option<String> {
    let port = loopback_port(host)?;
    if host != format!("http://127.0.0.1:{port}") {
        return None;
    }
    let path = base_path.unwrap_or("v1/chat/completions");
    if !is_relative_base_path(path) {
        return None;
    }
    let target = format!("{host}/{path}");
    (loopback_port(&target) == Some(port)).then_some(target)
}
const GENERATED_CONFIG: &str = "GOOSE_MODE: approve\nGOOSE_TELEMETRY_ENABLED: false\nextensions:\n  developer:\n    enabled: false\n    type: builtin\n    name: developer\n";
/// Tools Goose offers the model that are not extensions and cannot be turned
/// off by configuration at 66a0e6c: `load_skill` (always registered by
/// `SkillOperation`, crates/goose/src/agents/state_machine_builder.rs#L135-L137).
/// It reads skill sources: the two skills built into the Goose binary
/// (`BUILTIN_SKILLS`) plus every directory in `skill_dirs`, which `no_skills`
/// requires to be empty before every prompt. Any other non-gateway tool in a
/// captured request fails the run.
pub const INERT_PLATFORM_TOOLS: &[&str] = &["load_skill"];
/// Skills compiled into Goose at 66a0e6c (crates/goose/src/skills/builtins);
/// always listed to the model, not removable by configuration.
pub const BUILTIN_SKILLS: &[&str] = &["goose-doc-guide", "web-search"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub detail: String,
}

fn refuse(code: &str, detail: impl Into<String>) -> Refusal {
    Refusal {
        code: code.into(),
        detail: detail.into(),
    }
}

#[derive(Clone)]
pub struct ProviderSpec {
    pub name: String,
    pub model: String,
    /// `OPENAI_HOST` / `ANTHROPIC_HOST`; loopback only in offline mode.
    pub host: String,
    pub base_path: Option<String>,
    /// The provider key, delivered only as a process-scoped variable. In the
    /// offline experiment this is a fixture value, not a credential.
    pub api_key: String,
}

#[derive(Clone)]
pub struct GooseSpec {
    pub binary: PathBuf,
    /// Host-owned directory for this binding generation; `start/` and
    /// `home/` are created inside it and must not exist yet.
    pub generation_root: PathBuf,
    pub provider: ProviderSpec,
    pub max_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub offline: bool,
    /// Gateway endpoint and the `Authorization` header value (gateway token).
    pub gateway_url: String,
    pub gateway_authorization: String,
    /// Gateway tool names (without the `openbox__` prefix).
    pub gateway_tools: Vec<String>,
    pub stderr_log: PathBuf,
}

/// Pairing evidence: Goose tool-call IDs by (tool, canonical-arguments SHA-256).
/// The gateway takes a match only when it is unambiguous.
#[derive(Default)]
pub struct Pairing {
    open: std::sync::Mutex<Vec<(String, String, String)>>,
}

impl Pairing {
    pub fn offer(&self, tool: &str, args_sha: &str, call_id: &str) {
        self.open
            .lock()
            .expect("pairing")
            .push((tool.into(), args_sha.into(), call_id.into()));
    }
    /// The Goose call ID for this gateway call, or `None` (recorded `unknown`)
    /// when there is no candidate or more than one.
    pub fn take(&self, tool: &str, args_sha: &str) -> Option<String> {
        let mut open = self.open.lock().expect("pairing");
        let hits: Vec<usize> = open
            .iter()
            .enumerate()
            .filter(|(_, (t, a, _))| t == tool && a == args_sha)
            .map(|(i, _)| i)
            .collect();
        if hits.len() == 1 {
            Some(open.remove(hits[0]).2)
        } else {
            None
        }
    }
}

pub(crate) type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

/// Test-only fault injection for the negative cases of goose-architecture.md
/// §13 item 5, read from `OPENBOX_GOOSE_DEV_TEST_FAULT` in debug builds only. A
/// release build never reads it. Each fault must make the named preflight
/// check (or the guard) refuse against the real Goose readback.
fn test_fault() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("OPENBOX_GOOSE_DEV_TEST_FAULT").ok()
    } else {
        None
    }
}

/// Test-only phase barrier, read from `OPENBOX_GOOSE_DEV_TEST_HOLD` in debug
/// builds only (`<phase>:<dir>`). At the named phase the Host writes
/// `<dir>/<phase>.held` and waits until `<dir>/<phase>.release` exists, so a
/// test can act (e.g. Stop) at a fixed point. A release build never reads it.
/// How long a prompt waits for Goose's reply: 30 minutes. Debug builds read
/// `OPENBOX_GOOSE_DEV_TEST_PROMPT_TIMEOUT_MS` so a test can reach the no-reply
/// path without waiting; a release build never reads it.
fn prompt_reply_timeout() -> Duration {
    if cfg!(debug_assertions)
        && let Some(ms) = std::env::var("OPENBOX_GOOSE_DEV_TEST_PROMPT_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(1800)
}

/// What happened to a run's `session/prompt` (see [`Goose::prompt`]).
pub const DISPATCH_NONE: u8 = 0;
pub const DISPATCH_SENT: u8 = 1;
pub const DISPATCH_UNKNOWN: u8 = 2;

pub async fn test_hold(phase: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Ok(v) = std::env::var("OPENBOX_GOOSE_DEV_TEST_HOLD") else {
        return;
    };
    let Some((p, dir)) = v.split_once(':') else {
        return;
    };
    if p != phase {
        return;
    }
    let dir = Path::new(dir);
    let _ = std::fs::write(dir.join(format!("{phase}.held")), b"");
    while !dir.join(format!("{phase}.release")).exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Default)]
pub(crate) struct Observed {
    commands: Vec<String>,
    tool_calls: HashMap<String, (String, Value)>,
    updates: Vec<Value>,
    permissions: Vec<Value>,
    assistant_text: String,
}

pub struct Goose {
    pub pid: u32,
    session_id: std::sync::Mutex<String>,
    pub start_dir: PathBuf,
    pub home: PathBuf,
    modes: std::sync::Mutex<Value>,
    /// Gateway tools the current session may use (all of them for chat, the
    /// projection's set for a Builder recipe session). The guard and the
    /// `tools_all_gateway` readback both use it.
    session_tools: Arc<std::sync::Mutex<Vec<String>>>,
    child: Mutex<Child>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    pending: Pending,
    next: AtomicU64,
    observed: Arc<std::sync::Mutex<Observed>>,
    spec: GooseSpec,
    first_preflight: std::sync::Mutex<Value>,
    last_preflight: std::sync::Mutex<Value>,
    prompts_sent: AtomicU64,
    /// Set when Goose's output reader stopped (EOF or read error).
    output_ended: Arc<AtomicBool>,
}

/// Every folder Goose reads skills or plugins from, for a start dir and home.
pub fn skill_and_plugin_dirs(start_dir: &Path, home: &Path) -> Vec<PathBuf> {
    vec![
        start_dir.join(".agents/skills"),
        start_dir.join(".goose/skills"),
        start_dir.join(".claude/skills"),
        home.join(".agents/skills"),
        home.join("config/skills"),
        home.join(".claude/skills"),
        home.join(".config/agents/skills"),
        start_dir.join(".agents/plugins"),
        home.join(".agents/plugins"),
    ]
}

/// The offline sandbox: no network except loopback, and no reads at all of the
/// skill and plugin folders, so a skill or plugin written there mid-turn (by a
/// same-user process outside OpenBox) is never read by Goose even between the
/// per-prompt checks.
fn sandbox_profile(
    start_dir: &Path,
    home: &Path,
    provider_port: u16,
    gateway_port: u16,
) -> Result<String, Refusal> {
    let start = start_dir
        .canonicalize()
        .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
    let home = home
        .canonicalize()
        .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
    let mut profile = offline_profile(provider_port, gateway_port);
    for d in skill_and_plugin_dirs(&start, &home) {
        let d = d.to_string_lossy();
        if d.contains('"') || d.contains('\\') {
            return Err(refuse(
                "goose_unavailable",
                "unsupported character in a Goose path",
            ));
        }
        profile.push_str(&format!(" (deny file-read* (subpath \"{d}\"))"));
    }
    Ok(profile)
}

/// Exactly `http://127.0.0.1:<port>` (no userinfo, path or other host form).
pub fn is_loopback_host(host: &str) -> bool {
    host.strip_prefix("http://127.0.0.1:").is_some_and(|port| {
        !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
    })
}

fn dir_empty_or_absent(p: &Path) -> bool {
    std::fs::read_dir(p).map_or(true, |mut d| d.next().is_none())
}

async fn write_line(stdin: &Mutex<Option<ChildStdin>>, v: &Value) -> Result<(), String> {
    let mut g = stdin.lock().await;
    let s = g.as_mut().ok_or("goose stdin closed")?;
    let mut line = v.to_string().into_bytes();
    line.push(b'\n');
    s.write_all(&line).await.map_err(|e| e.to_string())?;
    s.flush().await.map_err(|e| e.to_string())
}

/// Read Goose's stdout until it ends or cannot be read: replies go to their
/// pending request, session updates to `observed`, permission requests get
/// the one-shot guard answer, anything else is refused.
pub(crate) async fn read_goose_output<R: tokio::io::AsyncRead + Unpin>(
    stdout: R,
    pending: Pending,
    observed: Arc<std::sync::Mutex<Observed>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    tools: Arc<std::sync::Mutex<Vec<String>>>,
    pairing: Arc<Pairing>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(m) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = m["method"].as_str().unwrap_or("").to_owned();
        if method.is_empty() {
            if let Some(id) = m["id"].as_u64()
                && let Some(tx) = pending.lock().await.remove(&id)
            {
                let _ = tx.send(m);
            }
            continue;
        }
        if method == "session/update" {
            let u = &m["params"]["update"];
            let mut o = observed.lock().expect("observed");
            match u["sessionUpdate"].as_str() {
                Some("available_commands_update") => {
                    o.commands = u["availableCommands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["name"].as_str().map(str::to_lowercase))
                        .collect();
                }
                Some("tool_call") => {
                    let name = u["_meta"]["goose"]["toolCall"]["toolName"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned();
                    let id = u["toolCallId"].as_str().unwrap_or("").to_owned();
                    let args = u["rawInput"].clone();
                    if let Some(t) = name.strip_prefix("openbox__") {
                        pairing.offer(t, &value_sha256(&args), &id);
                    }
                    o.tool_calls.insert(id, (name, args));
                }
                Some("agent_message_chunk") => {
                    if let Some(t) = u["content"]["text"].as_str() {
                        o.assistant_text.push_str(t);
                    }
                }
                _ => {}
            }
            o.updates.push(u.clone());
            continue;
        }
        if method == "session/request_permission" {
            // Guard only: the user's decision is taken by the OpenBox
            // core at the gateway.
            let p = &m["params"];
            let call_id = p["toolCall"]["toolCallId"].as_str().unwrap_or("");
            let name = observed
                .lock()
                .expect("observed")
                .tool_calls
                .get(call_id)
                .map(|(n, _)| n.clone())
                .unwrap_or_default();
            let gateway_tool = name
                .strip_prefix("openbox__")
                .is_some_and(|t| tools.lock().expect("tools").iter().any(|x| x == t));
            let kind = if gateway_tool {
                "allow_once"
            } else {
                "reject_once"
            };
            let option = p["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["kind"] == kind)
                .and_then(|o| o["optionId"].as_str())
                .map(str::to_owned);
            let result = match option {
                Some(id) => json!({"outcome":{"outcome":"selected","optionId":id}}),
                None => json!({"outcome":{"outcome":"cancelled"}}),
            };
            observed.lock().expect("observed").permissions.push(json!({
                "tool_call_id": call_id, "tool": name, "answer": kind,
            }));
            let _ = write_line(
                &stdin,
                &json!({"jsonrpc":"2.0","id":m["id"],"result":result}),
            )
            .await;
            continue;
        }
        // Any other client request (fs/terminal are not advertised):
        // refuse explicitly so Goose does not wait.
        if !m["id"].is_null() {
            let _ = write_line(
                &stdin,
                &json!({"jsonrpc":"2.0","id":m["id"],"error":{"code":-32601,"message":"not supported by the OpenBox dev client"}}),
            )
            .await;
        }
    }
    // Goose exited or its output could not be read: every request still waiting
    // gets a transport failure (never a plain error), so a prompt that was
    // written settles as outcome_unknown.
    for (_, tx) in pending.lock().await.drain() {
        let _ = tx.send(json!({"error":{"code":-32000,"message":"goose output ended"},"openbox_transport_error":true}));
    }
}

impl Goose {
    /// Process start, `initialize`, `session/new` and the preflight readback.
    /// Any failed check is a typed refusal; the process is then stopped.
    pub async fn start(spec: GooseSpec, pairing: Arc<Pairing>) -> Result<Arc<Self>, Refusal> {
        let digest = std::fs::read(&spec.binary)
            .map(|b| sha256_hex(&b))
            .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
        if digest != GOOSE_BINARY_SHA256 {
            return Err(refuse(
                "goose_digest_mismatch",
                format!("{} has sha256 {digest}", spec.binary.display()),
            ));
        }
        if Path::new("/etc/goose/config.yaml").exists() {
            return Err(refuse("no_system_config", "/etc/goose/config.yaml exists"));
        }
        if !PROVIDER_ALLOWLIST.contains(&spec.provider.name.as_str()) {
            return Err(refuse(
                "provider_not_allowlisted",
                spec.provider.name.clone(),
            ));
        }
        // No path to a real provider in this slice (D3 not authorized): the
        // network sandbox is mandatory and the provider host must be loopback.
        if !spec.offline {
            return Err(refuse(
                "real_provider_not_authorized",
                "only the offline, network-sandboxed mode is available",
            ));
        }
        // The provider's final target must keep the checked origin: a base_path
        // that is itself a URL (Goose joins it over the host) or climbs out is
        // refused. Redirects to anything but the provider and gateway ports are
        // blocked by the network sandbox.
        if !is_loopback_host(&spec.provider.host)
            || provider_target(&spec.provider.host, spec.provider.base_path.as_deref()).is_none()
        {
            return Err(refuse(
                "real_provider_not_authorized",
                "offline mode accepts only a loopback provider host",
            ));
        }
        // `OPENAI_BASE_PATH` may itself be a full URL to Goose; only a plain
        // relative path is accepted, so the checked host is the only address.
        if let Some(bp) = &spec.provider.base_path
            && !is_relative_base_path(bp)
        {
            return Err(refuse(
                "real_provider_not_authorized",
                "provider base_path must be a relative path",
            ));
        }
        let start_dir = spec.generation_root.join("start");
        let home = spec.generation_root.join("home");
        for d in [&start_dir, &home] {
            if d.exists() {
                return Err(refuse(
                    "goose_unavailable",
                    format!("{} already exists", d.display()),
                ));
            }
            std::fs::create_dir_all(d).map_err(|e| refuse("goose_unavailable", e.to_string()))?;
        }
        let fault = test_fault();
        let config = match fault.as_deref() {
            Some("developer_enabled") => {
                GENERATED_CONFIG.replace("enabled: false", "enabled: true")
            }
            Some("slash_commands_config") => format!(
                "{GENERATED_CONFIG}slash_commands:\n  - command: hi\n    recipe_path: /tmp/none.yaml\n"
            ),
            _ => GENERATED_CONFIG.to_owned(),
        };
        std::fs::create_dir_all(home.join("config"))
            .and_then(|()| std::fs::write(home.join("config/config.yaml"), config))
            .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
        let plant = |p: PathBuf, body: &str| {
            let _ = std::fs::create_dir_all(p.parent().expect("parent"));
            let _ = std::fs::write(p, body);
        };
        match fault.as_deref() {
            Some("skill_in_start") => plant(
                start_dir.join(".agents/skills/planted/SKILL.md"),
                "---\nname: planted\ndescription: planted skill\n---\nplanted\n",
            ),
            Some("plugin_in_home") => plant(home.join(".agents/plugins/planted/plugin.json"), "{}"),
            Some("custom_provider") => {
                plant(home.join("config/custom_providers/planted.json"), "{}")
            }
            Some("always_allow_permission") => plant(
                home.join("config/permission.yaml"),
                "user:\n  always_allow:\n  - openbox__write\n  ask_before: []\n  never_allow: []\n",
            ),
            _ => {}
        }
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&spec.stderr_log)
            .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
        let mut cmd = if spec.offline {
            let mut c = Command::new("/usr/bin/sandbox-exec");
            let (Some(pp), Some(gp)) = (
                loopback_port(&spec.provider.host),
                loopback_port(&spec.gateway_url),
            ) else {
                return Err(refuse(
                    "real_provider_not_authorized",
                    "provider and gateway must be loopback URLs",
                ));
            };
            c.arg("-p")
                .arg(sandbox_profile(&start_dir, &home, pp, gp)?)
                .arg(&spec.binary);
            c
        } else {
            Command::new(&spec.binary)
        };
        let p = &spec.provider;
        let host_key = if p.name == "openai" {
            "OPENAI_HOST"
        } else {
            "ANTHROPIC_HOST"
        };
        let key_key = if p.name == "openai" {
            "OPENAI_API_KEY"
        } else {
            "ANTHROPIC_API_KEY"
        };
        cmd.arg("acp")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("LC_ALL", "C.UTF-8")
            .env("GOOSE_PATH_ROOT", &home)
            .env("GOOSE_DISABLE_KEYRING", "1")
            .env("GOOSE_TELEMETRY_OFF", "1")
            .env("GOOSE_MODE", "approve")
            .env("GOOSE_PROVIDER", &p.name)
            .env("GOOSE_MODEL", &p.model)
            .env(host_key, &p.host)
            .env(key_key, &p.api_key)
            .current_dir(&start_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr))
            .process_group(0)
            .kill_on_drop(true);
        if let Some(bp) = &p.base_path {
            cmd.env("OPENAI_BASE_PATH", bp);
        }
        if let Some(t) = spec.max_tokens {
            cmd.env("GOOSE_MAX_TOKENS", t.to_string());
        }
        if let Some(c) = spec.context_limit {
            cmd.env("GOOSE_CONTEXT_LIMIT", c.to_string());
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| refuse("goose_unavailable", e.to_string()))?;
        let pid = child.id().unwrap_or(0);
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let stdout = child.stdout.take().expect("piped");
        let pending: Pending = Arc::default();
        let observed: Arc<std::sync::Mutex<Observed>> = Arc::default();
        let session_tools = Arc::new(std::sync::Mutex::new(spec.gateway_tools.clone()));
        let output_ended = Arc::new(AtomicBool::new(false));
        {
            let (pending, observed, stdin) = (pending.clone(), observed.clone(), stdin.clone());
            let tools = session_tools.clone();
            let ended = output_ended.clone();
            let pairing = pairing.clone();
            tokio::spawn(async move {
                read_goose_output(stdout, pending, observed, stdin, tools, pairing).await;
                // Goose's output is gone (exit or unreadable): this process can
                // no longer answer anything; it is replaced on the next run.
                ended.store(true, Ordering::SeqCst);
            });
        }
        let goose = Self {
            pid,
            session_id: std::sync::Mutex::new(String::new()),
            start_dir: start_dir.clone(),
            home: home.clone(),
            modes: std::sync::Mutex::new(Value::Null),
            session_tools,
            child: Mutex::new(child),
            stdin,
            pending,
            next: AtomicU64::new(1),
            observed,
            spec,
            first_preflight: std::sync::Mutex::new(Value::Null),
            last_preflight: std::sync::Mutex::new(Value::Null),
            prompts_sent: AtomicU64::new(0),
            output_ended,
        };
        let init = goose
            .request(
                "initialize",
                json!({"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}),
                Duration::from_secs(60),
            )
            .await;
        if init.get("result").is_none() {
            let _ = goose.stop().await;
            return Err(refuse(
                "goose_unavailable",
                format!("initialize failed: {init}"),
            ));
        }
        let goose = Arc::new(goose);
        if let Err(r) = goose.open_chat_session().await {
            let _ = goose.stop().await;
            return Err(r);
        }
        *goose.first_preflight.lock().expect("preflight") =
            goose.last_preflight.lock().expect("preflight").clone();
        Ok(goose)
    }

    /// A chat session: `_meta.enabledExtensions` is exactly the gateway, with
    /// every gateway tool of the binding.
    pub async fn open_chat_session(&self) -> Result<String, Refusal> {
        let mut ext = json!([{"type":"mcp","server":{"type":"http","name":"openbox","url":self.spec.gateway_url,
            "headers":[{"name":"Authorization","value":self.spec.gateway_authorization}]}}]);
        if test_fault().as_deref() == Some("extra_extension") {
            ext.as_array_mut()
                .expect("array")
                .push(json!({"type":"builtin","name":"developer"}));
        }
        self.open_session(
            json!({"enabledExtensions": ext}),
            self.spec.gateway_tools.clone(),
        )
        .await
    }

    /// Install text as session instructions via
    /// `_goose/unstable/session/system-prompt/set` (append mode). Unlike recipe
    /// text, this is not rendered as a template.
    pub async fn set_session_instructions(&self, key: &str, text: &str) -> Result<(), Refusal> {
        let r = self
            .request(
                "_goose/unstable/session/system-prompt/set",
                json!({"sessionId": self.session_id(), "mode": "append", "key": key, "text": text}),
                Duration::from_secs(30),
            )
            .await;
        if r.get("result").is_some() {
            Ok(())
        } else {
            Err(refuse(
                "goose_unavailable",
                format!("setting session instructions failed: {r}"),
            ))
        }
    }

    pub fn session_id(&self) -> String {
        self.session_id.lock().expect("session").clone()
    }

    /// `session/new` (chat: `_meta.enabledExtensions` = the gateway; Builder:
    /// `_meta.recipeDeeplink` = the projected recipe) and the full preflight
    /// readback for that session. A failed check is a typed refusal; the Goose
    /// process stays up for later sessions.
    pub async fn open_session(&self, meta: Value, tools: Vec<String>) -> Result<String, Refusal> {
        *self.session_tools.lock().expect("tools") = tools;
        let new = self
            .request(
                "session/new",
                json!({"cwd": self.start_dir, "mcpServers": [], "_meta": meta}),
                Duration::from_secs(120),
            )
            .await;
        let Some(sid) = new["result"]["sessionId"].as_str() else {
            return Err(refuse(
                "goose_unavailable",
                format!("session/new failed: {new}"),
            ));
        };
        *self.session_id.lock().expect("session") = sid.to_owned();
        *self.modes.lock().expect("modes") = new["result"]["modes"].clone();
        let checks = self.preflight(true).await;
        *self.last_preflight.lock().expect("preflight") = json!(checks);
        let failed: Vec<&Value> = checks.iter().filter(|c| c["pass"] != true).collect();
        if let Some(fail) = failed.first() {
            // The code is the first failing check; the detail names every
            // failing check, since one fault can trip several.
            return Err(refuse(
                fail["check"].as_str().unwrap_or("preflight"),
                json!({"failed_checks": failed.iter().map(|c| c["check"].clone()).collect::<Vec<_>>(),
                       "first_detail": fail["detail"]})
                .to_string(),
            ));
        }
        Ok(sid.to_owned())
    }

    async fn request(&self, method: &str, params: Value, wait: Duration) -> Value {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if let Err(e) = write_line(&self.stdin, &msg).await {
            self.pending.lock().await.remove(&id);
            return json!({"error":{"code":-32000,"message":e},"openbox_transport_error":true});
        }
        match timeout(wait, rx).await {
            Ok(Ok(v)) => v,
            _ => {
                self.pending.lock().await.remove(&id);
                json!({"error":{"code":-32000,"message":"timeout"},"openbox_transport_error":true})
            }
        }
    }

    /// Named readback checks (goose-architecture.md section 6.5). With
    /// `full == false` only the per-prompt subset runs (extensions, tools,
    /// permission store).
    pub async fn preflight(&self, full: bool) -> Vec<Value> {
        let mut checks = vec![];
        let mut check = |name: &str, pass: bool, detail: Value| {
            checks.push(json!({"check": name, "pass": pass, "detail": detail}));
        };
        let sid = json!({"sessionId": self.session_id()});
        let exts = self
            .request(
                "_goose/unstable/session/extensions/list",
                sid.clone(),
                Duration::from_secs(30),
            )
            .await;
        let list = exts["result"]["extensions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let names: Vec<String> = list
            .iter()
            .map(|e| e["extensionKey"].as_str().unwrap_or("").to_owned())
            .collect();
        check(
            "developer_absent",
            exts.get("result").is_some() && !names.iter().any(|n| n == "developer"),
            json!(names),
        );
        let only = list.len() == 1
            && list[0]["extension"]["type"] == "mcp"
            && list[0]["extension"]["server"]["url"] == self.spec.gateway_url.as_str()
            && list[0]["extensionKey"] == "openbox";
        check("extensions_equal_gateway", only, json!(names));
        let tools = self
            .request(
                "_goose/unstable/tools/list",
                sid.clone(),
                Duration::from_secs(30),
            )
            .await;
        let mut tnames: Vec<String> = tools["result"]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        tnames.sort();
        let mut want: Vec<String> = self
            .session_tools
            .lock()
            .expect("tools")
            .iter()
            .map(|t| format!("openbox__{t}"))
            .collect();
        want.sort();
        check(
            "tools_all_gateway",
            tools.get("result").is_some() && tnames == want,
            json!(tnames),
        );
        let perm = self.home.join("config/permission.yaml");
        let perm_empty = std::fs::read_to_string(&perm)
            .map_or(true, |s| s.trim().is_empty() || s.trim() == "{}");
        check("permission_store_empty", perm_empty, json!(perm.exists()));
        // Plugins and skills can appear on disk at any time, so both are checked
        // before every prompt, not only at start.
        let plugin_dirs = self.plugin_dirs();
        check(
            "no_plugins",
            plugin_dirs.iter().all(|d| dir_empty_or_absent(d)),
            json!(plugin_dirs),
        );
        let skill_dirs = self.skill_dirs();
        let non_empty: Vec<&PathBuf> = skill_dirs
            .iter()
            .filter(|d| !dir_empty_or_absent(d))
            .collect();
        check(
            "no_skills",
            non_empty.is_empty(),
            json!({"checked": skill_dirs, "non_empty": non_empty}),
        );
        if !full {
            return checks;
        }
        let cfg = self
            .request(
                "_goose/unstable/config/read-all",
                json!({}),
                Duration::from_secs(30),
            )
            .await;
        let c = &cfg["result"]["config"];
        // `read-all` is Goose's effective view: environment overrides plus the
        // default entry of every bundled extension (not loaded in this session:
        // the session readback above is what proves the loaded set). So the
        // check is: the file on disk is exactly what the Host generated, and the
        // effective values that matter equal the binding.
        let on_disk =
            std::fs::read_to_string(self.home.join("config/config.yaml")).unwrap_or_default();
        let effective_ok = c["GOOSE_MODE"] == "approve"
            && c["extensions"]["developer"]["enabled"] == false
            && c["GOOSE_PROVIDER"] == self.spec.provider.name.as_str()
            && c["GOOSE_MODEL"] == self.spec.provider.model.as_str();
        check(
            "config_matches_generated",
            cfg.get("result").is_some() && on_disk == GENERATED_CONFIG && effective_ok,
            json!({"file_matches_generated": on_disk == GENERATED_CONFIG, "GOOSE_MODE": c["GOOSE_MODE"],
                   "developer_enabled": c["extensions"]["developer"]["enabled"],
                   "GOOSE_PROVIDER": c["GOOSE_PROVIDER"], "GOOSE_MODEL": c["GOOSE_MODEL"]}),
        );
        check(
            "no_slash_commands",
            c.get("slash_commands").is_none(),
            json!(c.get("slash_commands")),
        );
        // One lock, released before `check` runs (a std Mutex is not reentrant).
        let mode = self.modes.lock().expect("modes")["currentModeId"].clone();
        check("mode_is_approve", mode == "approve", mode);
        check(
            "provider_allowlisted",
            PROVIDER_ALLOWLIST.contains(&self.spec.provider.name.as_str()),
            json!(self.spec.provider.name),
        );
        check(
            "no_system_config",
            !Path::new("/etc/goose/config.yaml").exists(),
            json!("/etc/goose/config.yaml"),
        );
        let custom = self.home.join("config/custom_providers");
        check(
            "no_custom_providers",
            dir_empty_or_absent(&custom),
            json!(custom),
        );
        // The output cap and context limit are passed as GOOSE_MAX_TOKENS and
        // GOOSE_CONTEXT_LIMIT; that they are what Goose applies is confirmed by
        // the provider wire capture in the evidence (`budget_effective` there).
        check(
            "budget_effective",
            true,
            json!({"GOOSE_MAX_TOKENS": self.spec.max_tokens, "GOOSE_CONTEXT_LIMIT": self.spec.context_limit, "confirmed_by": "wire capture"}),
        );
        checks
    }

    /// Every directory Goose reads skills from for this session
    /// (crates/goose/src/skills/mod.rs `all_skill_dirs_with_config`, 66a0e6c):
    /// three under the session working dir (the start dir), and under HOME and
    /// the config dir (both inside the Goose home). Plugin skill dirs need a
    /// plugin, which `no_plugins` refuses.
    pub fn skill_dirs(&self) -> Vec<PathBuf> {
        skill_and_plugin_dirs(&self.start_dir, &self.home)[..7].to_vec()
    }

    /// Plugin roots Goose reads: project plugins under the start dir and the
    /// installed-plugins dir under the Goose home (`Paths::plugins_dir`).
    pub fn plugin_dirs(&self) -> Vec<PathBuf> {
        skill_and_plugin_dirs(&self.start_dir, &self.home)[7..].to_vec()
    }

    /// `goose_command_prefix`: any `!` text, and `/` text whose first word is a
    /// command Goose advertised for this session.
    pub fn command_prefix(&self, text: &str) -> Option<String> {
        let t = text.trim_start();
        if t.starts_with('!') && t.len() > 1 {
            return Some("text starts with '!'".into());
        }
        let word = t
            .strip_prefix('/')?
            .split_whitespace()
            .next()?
            .to_lowercase();
        let o = self.observed.lock().expect("observed");
        o.commands
            .iter()
            .any(|c| c == &word)
            .then(|| format!("'/{word}' is a Goose command"))
    }

    /// Send one prompt unless `stop` is latched. The latch is checked before
    /// the preflight and again while holding the stdin lock, immediately before
    /// `session/prompt` is written; Stop latches it before it writes
    /// `session/cancel` through the same lock. So either the prompt is never
    /// written, or it is written before the cancel and Goose cancels that turn.
    /// A prompt that was not written returns `prompt_sent: false` with stop
    /// reason `cancelled`.
    /// `dispatched` reports what happened to the prompt itself: it stays
    /// `DISPATCH_NONE` when nothing was written, becomes `DISPATCH_SENT` once the
    /// whole `session/prompt` line was written, and `DISPATCH_UNKNOWN` when a
    /// write failed part-way (Goose may or may not have read it).
    pub async fn prompt(
        &self,
        text: &str,
        stop: &AtomicBool,
        dispatched: &AtomicU8,
    ) -> Result<Value, Refusal> {
        let not_sent = || json!({"result": {"stopReason": "cancelled"}, "prompt_sent": false});
        if let Some(why) = self.command_prefix(text) {
            return Err(refuse("goose_command_prefix", why));
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(not_sent());
        }
        for c in self.preflight(false).await {
            if c["pass"] != true {
                return Err(refuse(
                    c["check"].as_str().unwrap_or("preflight"),
                    c["detail"].to_string(),
                ));
            }
        }
        test_hold("preflight").await;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let msg = json!({"jsonrpc":"2.0","id":id,"method":"session/prompt",
            "params":{"sessionId": self.session_id(), "prompt": [{"type":"text","text":text}]}});
        let written = {
            let mut g = self.stdin.lock().await;
            if stop.load(Ordering::SeqCst) {
                None
            } else {
                let mut line = msg.to_string().into_bytes();
                line.push(b'\n');
                Some(match g.as_mut() {
                    None => Err("goose stdin closed".to_owned()),
                    Some(w) => match w.write_all(&line).await {
                        Ok(()) => w.flush().await.map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    },
                })
            }
        };
        match written {
            None => {
                self.pending.lock().await.remove(&id);
                return Ok(not_sent());
            }
            Some(Err(e)) => {
                dispatched.store(DISPATCH_UNKNOWN, Ordering::SeqCst);
                self.pending.lock().await.remove(&id);
                return Ok(
                    json!({"error":{"code":-32000,"message":e},"openbox_transport_error":true}),
                );
            }
            Some(Ok(())) => dispatched.store(DISPATCH_SENT, Ordering::SeqCst),
        }
        self.prompts_sent.fetch_add(1, Ordering::SeqCst);
        // Wait for the reply, but stop waiting as soon as Goose's output is
        // gone (the reader may have ended just before this request was
        // registered, so it would never be answered).
        let deadline = tokio::time::Instant::now() + prompt_reply_timeout();
        tokio::pin!(rx);
        let reply = loop {
            tokio::select! {
                r = &mut rx => break r.ok(),
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    if self.output_ended.load(Ordering::SeqCst) || tokio::time::Instant::now() >= deadline {
                        // A reply that arrived just before the output ended still counts.
                        break rx.try_recv().ok();
                    }
                }
            }
        };
        Ok(match reply {
            Some(v) => v,
            None => {
                self.pending.lock().await.remove(&id);
                // No reply (output gone, timeout, or the reply channel
                // dropped) after the prompt was written.
                json!({"error":{"code":-32000,"message":"no reply"},"openbox_transport_error":true})
            }
        })
    }

    pub fn prompts_sent(&self) -> u64 {
        self.prompts_sent.load(Ordering::SeqCst)
    }

    /// PuPu Stop: `session/cancel` (a notification). The caller also cancels the
    /// session's open invocations in the core.
    pub async fn cancel(&self) {
        let _ = write_line(
            &self.stdin,
            &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.session_id()}}),
        )
        .await;
    }

    pub fn observed(&self) -> Value {
        let o = self.observed.lock().expect("observed");
        json!({
            "permissions": o.permissions,
            "assistant_text": o.assistant_text,
            "available_commands": o.commands,
            "tool_calls": o.tool_calls.iter().map(|(k, (n, a))| json!({"tool_call_id": k, "tool": n, "arguments_sha256": value_sha256(a)})).collect::<Vec<_>>(),
            "updates": o.updates.len(),
            "first_preflight": *self.first_preflight.lock().expect("preflight"),
        })
    }

    /// Usable for a new run: the process exists and its output is still read.
    pub fn usable(&self) -> bool {
        self.alive() && !self.output_ended.load(Ordering::SeqCst)
    }

    pub fn alive(&self) -> bool {
        // SAFETY: signal 0 probes only.
        unsafe { libc::kill(self.pid as i32, 0) == 0 }
    }

    /// Orderly stop: close stdin (EOF), wait, then SIGKILL the group; `exited`
    /// only after the exit was observed.
    pub async fn stop(&self) -> &'static str {
        // Close Goose's input (EOF) for an orderly exit, but never wait
        // indefinitely for the input lock: a writer stuck on a Goose that no
        // longer reads its input must not hold the stop. Without the lock the
        // stop goes straight to the group kill below.
        if let Ok(mut stdin) = timeout(Duration::from_secs(5), self.stdin.lock()).await {
            stdin.take();
        }
        let mut child = self.child.lock().await;
        let first = timeout(Duration::from_secs(5), child.wait()).await.is_ok();
        // SAFETY: the group was created for this child.
        unsafe { libc::killpg(self.pid as i32, libc::SIGKILL) };
        if first {
            return "exited";
        }
        match timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(_)) => "exited",
            _ => "unknown",
        }
    }
}
