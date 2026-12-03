#[path = "engine_control.rs"]
mod engine_control;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::offline_acp_process;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "acp_sessions.rs"]
mod offline_acp_session;

use std::{
    collections::VecDeque,
    convert::Infallible,
    io::{self, IsTerminal, Write},
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Query, Request, State, rejection::QueryRejection},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
    routing::{get, post},
    serve::Listener,
};
use futures_util::{StreamExt, stream};
use openbox_host::{Event, Host, HostError, Request as HostRequest, Scope};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{Mutex, OwnedSemaphorePermit, Semaphore, watch},
    time::{self, MissedTickBehavior},
};

const MAX_CONNECTIONS: usize = 32;
const MAX_STREAMS: usize = 8;
const MAX_CONTROL_BODY: usize = 16 * 1024;
const CONTROL_BODY_DEADLINE: Duration = Duration::from_secs(3);
const FIXTURE_TICK: Duration = Duration::from_millis(80);

#[derive(Clone)]
struct AppState {
    host: Arc<Mutex<Host>>,
    changes: watch::Sender<u64>,
    streams: Arc<Semaphore>,
    authority: Arc<str>,
    token: Arc<str>,
    offline_diagnostics: Arc<serde_json::Value>,
    engine_manager: Option<engine_control::Manager>,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    offline_acp: Option<Arc<offline_acp_session::AcpSessions>>,
    /// C3 Box mode: the template admission result. When set, no host engine
    /// process is started and every session operation refuses before dispatch.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    box_admission: Option<Arc<Result<String, &'static str>>>,
}

impl AppState {
    fn new(host: Host, authority: &str, token: &str) -> Self {
        let (changes, _) = watch::channel(host.current_cursor());
        Self {
            host: Arc::new(Mutex::new(host)),
            changes,
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
            authority: authority.into(),
            token: token.into(),
            offline_diagnostics: Arc::new(json!({"status": "not_requested"})),
            engine_manager: None,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            offline_acp: None,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            box_admission: None,
        }
    }

    fn publish_cursor(&self, cursor: u64) {
        self.changes.send_if_modified(|latest| {
            if cursor == *latest {
                return false;
            }
            *latest = cursor;
            true
        });
    }
}

#[derive(Serialize)]
struct Bootstrap<'a> {
    endpoint: &'a str,
    token: &'a str,
}

pub(crate) async fn run() -> io::Result<()> {
    // A trusted launcher must keep the child stdout as a dedicated private pipe.
    // Read exactly one line from that pipe for the endpoint and bearer token.
    // Send the token only in the Authorization header, never an argument or URL.
    if io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "start the host with private piped stdout",
        ));
    }

    // Diagnostic startup owns subprocesses. Install handlers before any can start.
    let mut shutdown = if std::env::args_os().len() > 1 {
        Some(install_shutdown_handler()?)
    } else {
        None
    };
    let Some(diagnostics) = startup_diagnostics(shutdown.as_mut()).await? else {
        return Ok(());
    };
    if let Some(signals) = shutdown.as_mut() {
        tokio::select! { biased; _ = signals.wait() => return Ok(()), _ = std::future::ready(()) => {} }
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let authority = listener.local_addr()?.to_string();
    let token = random_hex::<32>()?;
    let epoch = random_hex::<16>()?;
    let config = engine_session_config()?;
    let mut state = AppState::new(Host::new(epoch.clone()), &authority, &token);
    state.engine_manager = config.map(|config| engine_control::Manager::new(epoch, config));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let box_template = pupu_box_template();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(path) = &box_template {
        // C3 Box mode: validate the PuPu chat arguments, admit the template,
        // and never start a host engine process (no silent host fallback).
        pupu_chat_config()?;
        state.box_admission = Some(Arc::new(crate::box_template::admit(
            path,
            crate::box_template::backend_supported(),
        )));
    } else if let Some(config) = offline_acp_config()?
        .or(official_chat_config()?)
        .or(pupu_chat_config()?)
    {
        state.offline_acp = Some(
            offline_acp_session::AcpSessions::new(config)
                .await
                .map_err(io::Error::other)?,
        );
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    reject_unsupported_offline_acp()?;
    state.offline_diagnostics = Arc::new(diagnostics);
    if let Some(signals) = shutdown.as_mut() {
        tokio::select! {
            biased;
            _ = signals.wait() => {
                #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                if let Some(acp) = &state.offline_acp { let _ = acp.shutdown().await; }
                return Ok(());
            },
            _ = std::future::ready(()) => {}
        }
    }
    // Not `?`: on macOS arm64 the offline ACP owner must be shut down first.
    #[cfg_attr(
        not(all(target_os = "macos", target_arch = "aarch64")),
        allow(clippy::question_mark)
    )]
    if let Err(error) = write_bootstrap(&format!("http://{authority}"), &token) {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if let Some(acp) = &state.offline_acp {
            let _ = acp.shutdown().await;
        }
        return Err(error);
    }

    tokio::spawn(drive_fixture(state.clone()));
    let manager = state.engine_manager.clone();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let acp = state.offline_acp.clone();
    let server = axum::serve(LimitedListener::new(listener), router(state));
    let result = if let Some(mut shutdown) = shutdown {
        tokio::select! { result = server => result, _ = shutdown.wait() => Ok(()), }
    } else {
        server.await
    };
    if let Some(manager) = manager {
        manager.shutdown().await;
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(acp) = acp {
        let _ = acp.shutdown().await;
    }
    result
}

struct ShutdownSignals {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

fn install_shutdown_handler() -> io::Result<ShutdownSignals> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(ShutdownSignals {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }
    #[cfg(not(unix))]
    {
        Ok(ShutdownSignals {})
    }
}

impl ShutdownSignals {
    async fn wait(&mut self) {
        #[cfg(unix)]
        tokio::select! { _ = self.term.recv() => {}, _ = self.interrupt.recv() => {} }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(feature = "offline-engine-diagnostics")]
async fn finish_current_probe<T>(
    future: impl std::future::Future<Output = T>,
    signal: impl std::future::Future<Output = ()>,
) -> Option<T> {
    tokio::pin!(future);
    tokio::pin!(signal);
    tokio::select! { biased; _ = &mut signal => return None, _ = std::future::ready(()) => {} }
    tokio::select! {
        biased;
        _ = &mut signal => { future.await; None },
        result = &mut future => {
            tokio::select! { biased; _ = &mut signal => None, _ = std::future::ready(()) => Some(result) }
        },
    }
}

async fn startup_diagnostics(
    mut shutdown: Option<&mut ShutdownSignals>,
) -> io::Result<Option<serde_json::Value>> {
    #[cfg(not(feature = "offline-engine-diagnostics"))]
    let _ = &mut shutdown;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty()
        || args.first().is_some_and(|arg| {
            arg == "--offline-engine-sessions"
                || arg == "--offline-acp"
                || arg == "--offline-pupu-chat-acp"
                || arg == "--official-chat-acp"
        })
    {
        return Ok(Some(json!({"status": "not_requested"})));
    }
    if args.len() != 3
        || args[0] != "--offline-engine-diagnostics"
        || !std::path::Path::new(&args[1]).is_absolute()
        || !std::path::Path::new(&args[2]).is_absolute()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid diagnostics option",
        ));
    }
    #[cfg(feature = "offline-engine-diagnostics")]
    {
        use openbox_engine_probe::{OfflineEngine, initialize_offline};
        let root = std::path::Path::new(&args[1]);
        let node = std::path::Path::new(&args[2]);
        let mut reports = Vec::new();
        for (engine, label, name, version) in [
            (
                OfflineEngine::Codex,
                "codex",
                "@agentclientprotocol/codex-acp",
                "2.12.1",
            ),
            (
                OfflineEngine::Claude,
                "claude",
                "@agentclientprotocol/claude-agent-acp",
                "0.113.0",
            ),
        ] {
            let node_for_engine = (engine == OfflineEngine::Codex).then_some(node);
            let Some(report) = finish_current_probe(
                initialize_offline(engine, root, node_for_engine),
                shutdown
                    .as_deref_mut()
                    .expect("diagnostic startup has signal handler")
                    .wait(),
            )
            .await
            else {
                return Ok(None);
            };
            reports.push(match report {
                Ok(report) if report.protocol_version == 1 && report.adapter_name == name && report.adapter_version == version =>
                    json!({"engine": label, "status": "initialized_offline", "protocol_version": 1, "adapter_name": name, "adapter_version": version}),
                _ => json!({"engine": label, "status": "unavailable"}),
            });
        }
        Ok(Some(
            json!({"status": "initialize_only", "engines": reports}),
        ))
    }
    #[cfg(not(feature = "offline-engine-diagnostics"))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "offline diagnostics are not enabled in this build",
        ))
    }
}

fn engine_session_config() -> io::Result<Option<engine_control::Config>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args
        .first()
        .is_some_and(|arg| arg == "--offline-engine-sessions")
    {
        return Ok(None);
    }
    if args.len() != 4
        || args[1..]
            .iter()
            .any(|arg| !std::path::Path::new(arg).is_absolute())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid engine session configuration",
        ));
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    #[allow(clippy::needless_return)]
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "engine sessions unavailable",
        ));
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    Ok(Some(engine_control::Config {
        vfkit: args[1].clone().into(),
        iso: args[2].clone().into(),
        assets: args[3].clone().into(),
    }))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn offline_acp_config() -> io::Result<Option<offline_acp_session::SessionConfig>> {
    use std::path::{Path, PathBuf};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.first().is_some_and(|arg| arg == "--offline-acp") {
        return Ok(None);
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid offline ACP configuration",
        )
    };
    if args.len() != 9 || !matches!(args[1].to_str(), Some("codex" | "claude")) {
        return Err(invalid());
    }
    for index in [2, 3, 5, 6, 7] {
        if !Path::new(&args[index]).is_absolute() {
            return Err(invalid());
        }
    }
    let node = if args[4] == "-" {
        None
    } else {
        if !Path::new(&args[4]).is_absolute() {
            return Err(invalid());
        }
        Some(PathBuf::from(&args[4]))
    };
    if args[1] == "codex" && node.is_none() {
        return Err(invalid());
    }
    let model_port = args[8]
        .to_str()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or_else(invalid)?;
    Ok(Some(offline_acp_session::SessionConfig {
        process: offline_acp_process::ProcessConfig {
            engine: args[1].to_string_lossy().into_owned(),
            assets: PathBuf::from(&args[3]),
            node,
            private_root: PathBuf::from(&args[2]),
            model_port,
            official: false,
            official_chat: false,
            pupu_chat: false,
            owned_broker: false,
        },
        state_dir: PathBuf::from(&args[2]),
        engine: args[1].to_string_lossy().into_owned(),
        mcp: PathBuf::from(&args[5]),
        vfkit: PathBuf::from(&args[6]),
        iso: PathBuf::from(&args[7]),
        official_chat: false,
        pupu_chat: false,
        chat_capabilities: false,
        cold_resume: false,
    }))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn official_chat_config() -> io::Result<Option<offline_acp_session::SessionConfig>> {
    use std::path::{Path, PathBuf};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.first().is_some_and(|arg| arg == "--official-chat-acp") {
        return Ok(None);
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid official chat configuration",
        )
    };
    if !(args.len() == 5 || args.len() == 6 && args[5] == "--chat-capabilities")
        || !matches!(args[1].to_str(), Some("codex" | "claude"))
        || !Path::new(&args[2]).is_absolute()
        || !Path::new(&args[3]).is_absolute()
    {
        return Err(invalid());
    }
    let node = if args[4] == "-" {
        None
    } else if Path::new(&args[4]).is_absolute() {
        Some(PathBuf::from(&args[4]))
    } else {
        return Err(invalid());
    };
    if (args[1] == "codex") != node.is_some() {
        return Err(invalid());
    }
    let root = PathBuf::from(&args[2]);
    if root.join("engine").exists() || root.join("state.json").exists() {
        return Err(invalid());
    }
    let engine = args[1].to_string_lossy().into_owned();
    Ok(Some(offline_acp_session::SessionConfig {
        process: offline_acp_process::ProcessConfig {
            engine: engine.clone(),
            assets: PathBuf::from(&args[3]),
            node,
            private_root: root.clone(),
            model_port: 0,
            official: true,
            official_chat: true,
            pupu_chat: false,
            owned_broker: false,
        },
        state_dir: root.join("chat-state"),
        engine,
        mcp: PathBuf::new(),
        vfkit: PathBuf::new(),
        iso: PathBuf::new(),
        official_chat: true,
        pupu_chat: false,
        chat_capabilities: args.len() == 6,
        cold_resume: false,
    }))
}

/// Parse the trailing options of `--offline-pupu-chat-acp` (after the five
/// positional arguments): each at most once, any order, nothing else.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn pupu_chat_options(args: &[std::ffi::OsString]) -> Option<(bool, Option<std::path::PathBuf>)> {
    let mut cold_resume = false;
    let mut box_template = None;
    let mut rest = args.get(6..)?.iter();
    while let Some(arg) = rest.next() {
        if arg == "--pupu-tools-cold-resume" && !cold_resume {
            cold_resume = true;
        } else if arg == "--box-template" && box_template.is_none() {
            let path = std::path::PathBuf::from(rest.next()?);
            if !path.is_absolute() {
                return None;
            }
            box_template = Some(path);
        } else {
            return None;
        }
    }
    Some((cold_resume, box_template))
}
/// The C3 Box template requested for this PuPu chat Host, if any.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn pupu_box_template() -> Option<std::path::PathBuf> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args
        .first()
        .is_some_and(|arg| arg == "--offline-pupu-chat-acp")
    {
        return None;
    }
    pupu_chat_options(&args).and_then(|(_, template)| template)
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn pupu_chat_config() -> io::Result<Option<offline_acp_session::SessionConfig>> {
    use std::path::{Path, PathBuf};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args
        .first()
        .is_some_and(|arg| arg == "--offline-pupu-chat-acp")
    {
        return Ok(None);
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid offline PuPu chat configuration",
        )
    };
    // Trailing options: `--pupu-tools-cold-resume` (BC-044 opt-in) and
    // `--box-template <absolute path>` (C3 Box mode, see `pupu_box_template`).
    let Some((cold_resume, _)) = pupu_chat_options(&args) else {
        return Err(invalid());
    };
    if args.len() < 6
        || !matches!(args[1].to_str(), Some("codex" | "claude"))
        || !Path::new(&args[2]).is_absolute()
        || !Path::new(&args[3]).is_absolute()
    {
        return Err(invalid());
    }
    let node = if args[4] == "-" {
        None
    } else if Path::new(&args[4]).is_absolute() {
        Some(PathBuf::from(&args[4]))
    } else {
        return Err(invalid());
    };
    if (args[1] == "codex") != node.is_some() {
        return Err(invalid());
    }
    let port = args[5]
        .to_str()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or_else(invalid)?;
    let root = PathBuf::from(&args[2]);
    let engine = args[1].to_string_lossy().into_owned();
    Ok(Some(offline_acp_session::SessionConfig {
        process: offline_acp_process::ProcessConfig {
            engine: engine.clone(),
            assets: PathBuf::from(&args[3]),
            node,
            private_root: root.clone(),
            model_port: port,
            official: false,
            official_chat: false,
            pupu_chat: true,
            owned_broker: false,
        },
        state_dir: root,
        engine,
        mcp: PathBuf::new(),
        vfkit: PathBuf::new(),
        iso: PathBuf::new(),
        official_chat: false,
        pupu_chat: true,
        chat_capabilities: false,
        cold_resume,
    }))
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn reject_unsupported_offline_acp() -> io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--offline-acp" || arg == "--offline-pupu-chat-acp")
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "offline ACP requires macOS arm64",
        ));
    }
    Ok(())
}

fn random_hex<const SIZE: usize>() -> io::Result<String> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0_u8; SIZE];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("system randomness unavailable"))?;
    let mut hex = String::with_capacity(2 * SIZE);
    for byte in bytes {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    Ok(hex)
}

fn write_bootstrap(endpoint: &str, token: &str) -> io::Result<()> {
    let mut pipe = io::stdout().lock();
    serde_json::to_writer(&mut pipe, &Bootstrap { endpoint, token })?;
    pipe.write_all(b"\n")?;
    pipe.flush()
}

fn router(state: AppState) -> Router {
    let router = Router::new();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let router = router
        .route("/v1/offline/auth", post(offline_auth))
        .route("/v1/offline/capabilities", post(offline_capabilities))
        .route(
            "/v1/offline/box_capabilities",
            post(offline_box_capabilities),
        )
        .route(
            "/v1/offline/start",
            post(offline_start).layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/v1/offline/media_capabilities",
            post(offline_media_capabilities),
        )
        .route("/v1/offline/poll", post(offline_poll))
        .route("/v1/offline/cancel", post(offline_cancel))
        .route("/v1/offline/respond", post(offline_respond))
        .route(
            "/v1/offline/question_respond",
            post(offline_question_respond).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route(
            "/v1/offline/question_capabilities",
            post(offline_question_capabilities),
        )
        .route("/v1/offline/tools/claim", post(offline_tools_claim))
        .route(
            "/v1/offline/tools/update",
            post(offline_tools_update).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route("/v1/offline/tools/decision", post(offline_tools_decision));
    router
        .route("/v1/control", post(control))
        .route("/v1/engine-control", post(engine_control_route))
        .route("/v1/events", get(events))
        .fallback(|request: Request| async {
            reject_unread(
                request,
                transport_error(StatusCode::NOT_FOUND, "NotFound", "route is unavailable"),
            )
            .await
        })
        .method_not_allowed_fallback(|request: Request| async {
            reject_unread(
                request,
                transport_error(
                    StatusCode::METHOD_NOT_ALLOWED,
                    "Unsupported",
                    "method is unavailable",
                ),
            )
            .await
        })
        .layer(DefaultBodyLimit::max(MAX_CONTROL_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

async fn drive_fixture(state: AppState) {
    let mut ticks = time::interval(FIXTURE_TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticks.tick().await;
    loop {
        ticks.tick().await;
        let mut host = state.host.lock().await;
        if host.advance() {
            state.publish_cursor(host.current_cursor());
        }
    }
}

/// Answer a request rejected before its body was read. Closing a socket that
/// still holds unread request bytes makes the kernel send RST, which can
/// discard the response before the client reads it. Drain a small bounded
/// body for a short time first; larger or slower bodies still get the early
/// close.
async fn reject_unread(request: Request, response: Response) -> Response {
    const DRAIN_LIMIT: usize = 64 * 1024;
    let _ = time::timeout(
        std::time::Duration::from_millis(500),
        axum::body::to_bytes(request.into_body(), DRAIN_LIMIT),
    )
    .await;
    response
}

async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let host = only_header(request.headers(), header::HOST).map(HeaderValue::as_bytes);
    let authority = request.uri().authority().map(|value| value.as_str());
    let required_host = state.authority.as_ref();
    if host != Some(required_host.as_bytes()) || authority.is_some_and(|host| host != required_host)
    {
        return reject_unread(
            request,
            transport_error(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "invalid loopback Host",
            ),
        )
        .await;
    }
    if request.headers().contains_key(header::ORIGIN) {
        return reject_unread(
            request,
            transport_error(
                StatusCode::FORBIDDEN,
                "PermissionDenied",
                "cross-origin clients are unavailable",
            ),
        )
        .await;
    }
    if !authorized(request.headers(), state.token.as_bytes()) {
        return reject_unread(
            request,
            transport_error(
                StatusCode::UNAUTHORIZED,
                "PermissionDenied",
                "bearer authorization required",
            ),
        )
        .await;
    }

    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store"),
    );
    response
}

fn only_header(headers: &HeaderMap, name: HeaderName) -> Option<&HeaderValue> {
    let matching = headers.get_all(name);
    let mut values = matching.iter();
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn authorized(headers: &HeaderMap, expected: &[u8]) -> bool {
    let Some(candidate) = only_header(headers, header::AUTHORIZATION)
        .and_then(|value| value.as_bytes().strip_prefix(b"Bearer "))
    else {
        return false;
    };
    candidate.len() == expected.len()
        && candidate
            .iter()
            .zip(expected)
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

async fn control(State(state): State<AppState>, request: Request) -> Response {
    if request.uri().query().is_some() {
        return reject_unread(
            request,
            transport_error(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "control accepts no query parameters",
            ),
        )
        .await;
    }

    let parsed = time::timeout(
        CONTROL_BODY_DEADLINE,
        Json::<HostRequest>::from_request(request, &state),
    )
    .await;
    let request = match parsed {
        Ok(Ok(Json(request))) => request,
        Ok(Err(error)) => {
            let status = error.status();
            return if status == StatusCode::PAYLOAD_TOO_LARGE {
                transport_error(status, "ResourceExhausted", "control body exceeds limit")
            } else {
                transport_error(status, "InvalidRequest", "invalid control JSON")
            };
        }
        Err(_) => {
            return transport_error(
                StatusCode::REQUEST_TIMEOUT,
                "InvalidRequest",
                "control body deadline elapsed",
            );
        }
    };

    let request_id = request.request_id.clone();
    let is_negotiate = request.is_negotiate();
    let result = {
        let mut host = state.host.lock().await;
        let result = host.execute(request);
        state.publish_cursor(host.current_cursor());
        result
    };
    match result {
        Ok(mut value) => {
            if is_negotiate {
                value["offline_diagnostics"] = (*state.offline_diagnostics).clone();
            }
            Json(json!({ "request_id": request_id, "result": value })).into_response()
        }
        Err(error) => host_error(Some(&request_id), error),
    }
}

async fn engine_control_route(State(state): State<AppState>, request: Request) -> Response {
    if request.uri().query().is_some() {
        return reject_unread(
            request,
            transport_error(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "control accepts no query parameters",
            ),
        )
        .await;
    }
    match time::timeout(
        CONTROL_BODY_DEADLINE,
        Json::<engine_control::Request>::from_request(request, &state),
    )
    .await
    {
        // Detached for the same reason as offline session operations: a client
        // disconnect must not abandon a supervised engine operation mid-await.
        Ok(Ok(Json(request))) => {
            tokio::spawn(engine_control::control(state.engine_manager, request))
                .await
                .unwrap_or_else(|_| {
                    transport_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal",
                        "engine control task failed",
                    )
                })
        }
        Ok(Err(error)) => transport_error(error.status(), "InvalidRequest", "invalid control JSON"),
        Err(_) => transport_error(
            StatusCode::REQUEST_TIMEOUT,
            "InvalidRequest",
            "control body deadline elapsed",
        ),
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineAuth {}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineStart {
    chat_id: String,
    text: String,
    run_id: String,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    tool_id: Option<String>,
    #[serde(default)]
    skill_snapshot: Option<offline_acp_session::SkillSnapshot>,
    #[serde(default)]
    tool_binding: Option<crate::generic_broker::ToolBinding>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    prompt_parts: Vec<crate::prompt_parts::PromptPart>,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflinePoll {
    run_id: String,
    chat_id: String,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineRespond {
    run_id: String,
    chat_id: String,
    approval_id: String,
    decision: String,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_body<T: serde::de::DeserializeOwned>(
    state: &AppState,
    request: Request,
) -> Result<T, Box<Response>> {
    if let Some(admission) = &state.box_admission {
        // Box mode: refuse before any session work, with the admission reason.
        return Err(Box::new(
            reject_unread(
                request,
                (
                    StatusCode::CONFLICT,
                    Json(json!({"error": crate::box_template::refusal(admission)})),
                )
                    .into_response(),
            )
            .await,
        ));
    }
    offline_body_any(state, request).await
}
/// Body parsing for routes that also answer in Box mode (capabilities).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_body_any<T: serde::de::DeserializeOwned>(
    state: &AppState,
    request: Request,
) -> Result<T, Box<Response>> {
    if state.offline_acp.is_none() && state.box_admission.is_none() {
        return Err(Box::new(
            reject_unread(
                request,
                transport_error(StatusCode::NOT_FOUND, "NotFound", "route is unavailable"),
            )
            .await,
        ));
    }
    if request.uri().query().is_some() {
        return Err(Box::new(
            reject_unread(
                request,
                transport_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidRequest",
                    "query is unavailable",
                ),
            )
            .await,
        ));
    }
    match time::timeout(
        CONTROL_BODY_DEADLINE,
        Json::<T>::from_request(request, state),
    )
    .await
    {
        Ok(Ok(Json(value))) => Ok(value),
        Ok(Err(error)) => Err(Box::new(transport_error(
            error.status(),
            "InvalidRequest",
            "invalid control JSON",
        ))),
        Err(_) => Err(Box::new(transport_error(
            StatusCode::REQUEST_TIMEOUT,
            "InvalidRequest",
            "control body deadline elapsed",
        ))),
    }
}
/// Run an offline session operation on its own task. axum drops a handler's
/// future when the client disconnects; session operations hold registrations,
/// locks, owned processes and half-written state across awaits, so they must
/// run to completion (or to their own cancellation) regardless of the client.
/// The outcome stays queryable through the operation's normal replay paths.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn detached<F>(operation: F) -> Result<serde_json::Value, String>
where
    F: std::future::Future<Output = Result<serde_json::Value, String>> + Send + 'static,
{
    tokio::spawn(operation)
        .await
        .unwrap_or_else(|_| Err("OPENBOX_HOST_OPERATION_FAILED".into()))
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn offline_result(result: Result<serde_json::Value, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(message) => (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response(),
    }
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_capabilities(State(state): State<AppState>, request: Request) -> Response {
    let _: OfflineAuth = match offline_body_any(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    // Instance capability: what this running Host mode actually admits. The
    // one-shot `--offline-capabilities` probe reports what the binary supports
    // in `--offline-pupu-chat-acp` mode on this platform; Main admits cold
    // recovery from this instance answer, never from the binary probe alone.
    let cold_resume = state
        .offline_acp
        .as_ref()
        .is_some_and(|acp| acp.cold_resume_supported());
    Json(offline_capabilities_body(cold_resume)).into_response()
}
/// C3 Box instance capability. CLOSED `openbox.offline.box-capabilities.v1`:
/// `execution` is `not_configured` (no Box mode) or `unavailable` with the
/// admission `reason`; this Host build never reports Box execution available.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_box_capabilities(State(state): State<AppState>, request: Request) -> Response {
    let _: OfflineAuth = match offline_body_any(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    Json(crate::box_template::capabilities(
        state.box_admission.as_deref(),
    ))
    .into_response()
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn offline_capabilities_body(cold_resume: bool) -> serde_json::Value {
    json!({"schema":"openbox.offline.capabilities.v1","pupu_tools_multiturn":true,"pupu_tools_cancel":1,"pupu_tools_cold_resume":if cold_resume { 1 } else { 0 }})
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineQuestionRespond {
    chat_id: String,
    run_id: String,
    question_id: String,
    revision: String,
    action: String,
    answers: serde_json::Value,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_media_capabilities(State(state): State<AppState>, request: Request) -> Response {
    let _: OfflineAuth = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    Json(
        state
            .offline_acp
            .as_ref()
            .expect("checked")
            .media_capabilities()
            .await,
    )
    .into_response()
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_question_capabilities(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let _: OfflineAuth = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let supported = state
        .offline_acp
        .as_ref()
        .expect("checked")
        .supports_questions();
    Json(json!({"schema":"openbox.offline.question-capabilities.v1","supported":supported}))
        .into_response()
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_question_respond(State(state): State<AppState>, request: Request) -> Response {
    let q: OfflineQuestionRespond = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move {
            acp.question_respond(
                &q.chat_id,
                &q.run_id,
                &q.question_id,
                &q.revision,
                &q.action,
                q.answers,
            )
            .await
        })
        .await,
    )
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_auth(State(state): State<AppState>, request: Request) -> Response {
    let _: OfflineAuth = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    offline_result(
        state
            .offline_acp
            .as_ref()
            .expect("checked")
            .check_auth()
            .await,
    )
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_start(State(state): State<AppState>, request: Request) -> Response {
    let request: OfflineStart = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move {
            acp.start(
                &request.chat_id,
                &request.text,
                &request.run_id,
                request.model_id.as_deref(),
                request.tool_id.as_deref(),
                request.skill_snapshot,
                request.tool_binding,
                request.reasoning_effort.as_deref(),
                request.prompt_parts,
            )
            .await
        })
        .await,
    )
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_poll(State(state): State<AppState>, request: Request) -> Response {
    let request: OfflinePoll = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(detached(async move { acp.poll(&request.run_id, &request.chat_id).await }).await)
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_cancel(State(state): State<AppState>, request: Request) -> Response {
    let request: OfflinePoll = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move { acp.cancel(&request.chat_id, &request.run_id).await }).await,
    )
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_respond(State(state): State<AppState>, request: Request) -> Response {
    let request: OfflineRespond = match offline_body(&state, request).await {
        Ok(value) => value,
        Err(error) => return *error,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move {
            acp.respond(
                &request.run_id,
                &request.chat_id,
                &request.approval_id,
                &request.decision,
            )
            .await
        })
        .await,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    epoch: String,
    session_id: String,
    generation: String,
    after: String,
}

async fn events(
    State(state): State<AppState>,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return transport_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "invalid event subscription query",
        );
    };
    let scope = Scope {
        epoch: query.epoch,
        session_id: query.session_id,
        generation: query.generation,
    };
    let Ok(permit) = state.streams.clone().try_acquire_owned() else {
        return transport_error(
            StatusCode::TOO_MANY_REQUESTS,
            "ResourceExhausted",
            "event subscription limit reached",
        );
    };

    // Subscribe before querying so a change between replay and live polling is observed.
    let changes = state.changes.subscribe();
    let replay = state.host.lock().await.events_after(&scope, &query.after);
    let pending = match replay {
        Ok(events) => events.into(),
        Err(error) => return host_error(None, error),
    };
    let events = EventStream {
        host: state.host,
        changes,
        scope,
        cursor: query.after,
        pending,
        closed: false,
        _permit: permit,
    };
    let ready = stream::once(std::future::ready(Ok(SseEvent::default().comment("ready"))));
    Sse::new(ready.chain(stream::unfold(events, EventStream::next)))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

struct EventStream {
    host: Arc<Mutex<Host>>,
    changes: watch::Receiver<u64>,
    scope: Scope,
    cursor: String,
    pending: VecDeque<Event>,
    closed: bool,
    _permit: OwnedSemaphorePermit,
}

impl EventStream {
    async fn next(mut self) -> Option<(Result<SseEvent, Infallible>, Self)> {
        while !self.closed {
            if let Some(update) = self.pending.pop_front() {
                let frame = SseEvent::default()
                    .event("update")
                    .id(&update.cursor)
                    .json_data(&update);
                match frame {
                    Ok(frame) => {
                        self.cursor = update.cursor;
                        return Some((Ok(frame), self));
                    }
                    Err(_) => {
                        self.closed = true;
                        return Some((Ok(internal_stream_error()), self));
                    }
                }
            }
            if self.changes.changed().await.is_err() {
                return None;
            }
            let replay = self
                .host
                .lock()
                .await
                .events_after(&self.scope, &self.cursor);
            match replay {
                Ok(events) => self.pending = events.into(),
                Err(error) => {
                    self.closed = true;
                    let frame = SseEvent::default()
                        .event("error")
                        .json_data(&error)
                        .unwrap_or_else(|_| internal_stream_error());
                    return Some((Ok(frame), self));
                }
            }
        }
        None
    }
}

fn internal_stream_error() -> SseEvent {
    SseEvent::default()
        .event("error")
        .data(r#"{"code":"Internal","message":"cannot encode event"}"#)
}

fn transport_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "request_id": null, "error": { "code": code, "message": message } })),
    )
        .into_response()
}

fn host_error(request_id: Option<&str>, error: HostError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(json!({ "request_id": request_id, "error": error })),
    )
        .into_response()
}

struct LimitedListener {
    listener: TcpListener,
    connections: Arc<Semaphore>,
}

impl LimitedListener {
    fn new(listener: TcpListener) -> Self {
        Self {
            listener,
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        }
    }
}

impl Listener for LimitedListener {
    type Io = LimitedConnection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let permit = self
            .connections
            .clone()
            .acquire_owned()
            .await
            .expect("connection semaphore is never closed");
        let (stream, address) = Listener::accept(&mut self.listener).await;
        (
            LimitedConnection {
                stream,
                _permit: permit,
            },
            address,
        )
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

struct LimitedConnection {
    stream: TcpStream,
    _permit: OwnedSemaphorePermit,
}

impl AsyncRead for LimitedConnection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buffer)
    }
}

impl AsyncWrite for LimitedConnection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(all(test, feature = "offline-engine-diagnostics"))]
mod shutdown_tests {
    use super::*;
    #[tokio::test]
    async fn interruption_waits_for_inflight_probe_and_prevents_next() {
        let (signal, received) = tokio::sync::oneshot::channel();
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, released) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            finish_current_probe(
                async {
                    let _ = started.send(());
                    let _ = released.await;
                    7
                },
                async {
                    let _ = received.await;
                },
            )
            .await
        });
        running.await.unwrap();
        signal.send(()).unwrap();
        tokio::task::yield_now().await;
        assert!(!worker.is_finished());
        finish.send(()).unwrap();
        assert_eq!(worker.await.unwrap(), None);
    }
    #[tokio::test]
    async fn already_ready_signal_wins_over_ready_probe() {
        assert_eq!(finish_current_probe(async { 7 }, async {}).await, None);
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolClaim {
    chat_id: String,
    run_id: String,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolUpdate {
    chat_id: String,
    run_id: String,
    claim_id: String,
    kind: String,
    #[serde(default)]
    interaction: Option<serde_json::Value>,
    #[serde(default)]
    result: Option<serde_json::Value>,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolDecision {
    chat_id: String,
    run_id: String,
    claim_id: String,
    interaction_id: String,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_tools_claim(State(state): State<AppState>, request: Request) -> Response {
    let q: ToolClaim = match offline_body(&state, request).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(detached(async move { acp.generic_claim(&q.chat_id, &q.run_id).await }).await)
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_tools_update(State(state): State<AppState>, request: Request) -> Response {
    let q: ToolUpdate = match offline_body(&state, request).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    let data = match (q.kind.as_str(), q.interaction, q.result) {
        ("interaction", Some(v), None) | ("result", None, Some(v)) => v,
        _ => return transport_error(StatusCode::BAD_REQUEST, "InvalidRequest", "invalid update"),
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move {
            acp.generic_update(&q.chat_id, &q.run_id, &q.claim_id, &q.kind, data)
                .await
        })
        .await,
    )
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn offline_tools_decision(State(state): State<AppState>, request: Request) -> Response {
    let q: ToolDecision = match offline_body(&state, request).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    let acp = state.offline_acp.clone().expect("checked");
    offline_result(
        detached(async move {
            acp.generic_decision(&q.chat_id, &q.run_id, &q.claim_id, &q.interaction_id)
                .await
        })
        .await,
    )
}
