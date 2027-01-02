//! Durable offline ACP session ownership and correlation.
use super::offline_acp_process::{Inbound, Process, ProcessConfig};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Mutex, RwLock};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillIdentity {
    source: String,
    source_id: String,
    name: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSnapshot {
    identity: SkillIdentity,
    inventory_revision: String,
    skill_revision: String,
    body_sha256: String,
    body: String,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    resources: Option<Vec<SkillResource>>,
    #[serde(default)]
    scripts: Option<Vec<SkillScript>>,
    #[serde(default)]
    bundle_digest: Option<String>,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SkillResource {
    path: String,
    size: usize,
    sha256: String,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SkillScript {
    id: String,
    sha256: String,
    interpreter: String,
    max_arguments: usize,
    max_argument_bytes: usize,
    timeout_seconds: usize,
}
impl SkillSnapshot {
    fn valid(&self) -> bool {
        use sha2::{Digest, Sha256};
        fn revision(s: &str) -> bool {
            s.strip_prefix("sha256:").is_some_and(valid_digest)
        }
        fn valid_digest(s: &str) -> bool {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        fn identity_part(s: &str) -> bool {
            !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
        }
        let identity = match self.identity.source.as_str() {
            "skillpack" => {
                self.identity.source_id.starts_with("skillpack.")
                    && self.identity.source_id.len() > "skillpack.".len()
            }
            "project-unchain" | "project-agents" | "user-unchain" | "user-agents" => {
                self.schema.as_deref() == Some("openbox.skill.bundle.v2")
                    && self.identity.source_id.starts_with('/')
            }
            _ => false,
        };
        let basic = identity
            && identity_part(&self.identity.source_id)
            && identity_part(&self.identity.name)
            && revision(&self.inventory_revision)
            && revision(&self.skill_revision)
            && valid_digest(&self.body_sha256)
            && !self.body.trim().is_empty()
            && self.body.len() <= 65536
            && format!("{:x}", Sha256::digest(self.body.as_bytes())) == self.body_sha256;
        if !basic {
            return false;
        }
        let (Some(schema), Some(resources), Some(scripts), Some(bundle)) = (
            &self.schema,
            &self.resources,
            &self.scripts,
            &self.bundle_digest,
        ) else {
            return self.schema.is_none()
                && self.resources.is_none()
                && self.scripts.is_none()
                && self.bundle_digest.is_none();
        };
        let safe_path = |p: &str| {
            !p.is_empty()
                && p.len() <= 1024
                && !p.starts_with('/')
                && !p.contains('\\')
                && !p.chars().any(char::is_control)
                && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
        };
        if schema != "openbox.skill.bundle.v2"
            || self.identity.source == "skillpack" && (!resources.is_empty() || !scripts.is_empty())
            || self.identity.source != "skillpack"
                && !resources.iter().any(|r| r.path == "SKILL.md")
            || resources.len() > 256
            || scripts.len() > 16
            || !revision(bundle)
            || resources.windows(2).any(|w| w[0].path >= w[1].path)
            || resources
                .iter()
                .any(|r| !safe_path(&r.path) || r.size > 65536 || !valid_digest(&r.sha256))
            || resources
                .iter()
                .try_fold(0usize, |n, r| n.checked_add(r.size))
                .is_none_or(|n| n > 2 * 1024 * 1024)
            || scripts.windows(2).any(|w| w[0].id >= w[1].id)
            || scripts.iter().any(|script| {
                !safe_path(&script.id)
                    || !script.id.starts_with("scripts/")
                    || !script.id.ends_with(".py")
                    || script.interpreter != "packaged-python-stdlib-subset"
                    || script.max_arguments != 32
                    || script.max_argument_bytes != 4096
                    || script.timeout_seconds != 30
                    || !resources
                        .iter()
                        .any(|r| r.path == script.id && r.sha256 == script.sha256)
            })
        {
            return false;
        }
        let core = json!({"identity":self.identity,"inventory_revision":self.inventory_revision,"skill_revision":self.skill_revision,"body_sha256":self.body_sha256,"resources":resources,"scripts":scripts});
        let Ok(bytes) = serde_json::to_vec(&core) else {
            return false;
        };
        *bundle == format!("sha256:{:x}", Sha256::digest(bytes))
    }
    fn metadata(&self) -> Value {
        let mut result = json!({"identity":self.identity,"inventory_revision":self.inventory_revision,"skill_revision":self.skill_revision,"body_sha256":self.body_sha256});
        if self.schema.is_some() {
            result["schema"] = json!(self.schema);
            result["bundle_digest"] = json!(self.bundle_digest);
            result["resources"] = json!(self.resources);
            result["scripts"] = json!(self.scripts);
        }
        result
    }
    fn projection(&self) -> String {
        let mut projection = format!(
            "Read-only skill snapshot\nName: {}\nSource: skillpack/{}\nRevision: {}\n\n{}",
            self.identity.name, self.identity.source_id, self.skill_revision, self.body
        );
        if let (Some(resources), Some(scripts), Some(bundle)) =
            (&self.resources, &self.scripts, &self.bundle_digest)
        {
            projection = projection.replacen("Read-only skill snapshot", "Skill snapshot", 1);
            projection.push_str(&format!(
                "\n\nFrozen skill bundle: {}\nResources: {}\nScripts: {}\nUse the selected skill_resource_read and skill_script_run tools when available; resource and script access remains subject to the tool's approval and execution policy.",
                bundle,
                json!(resources),
                json!(scripts)
            ));
        }
        projection
    }
}
pub struct SessionConfig {
    pub process: ProcessConfig,
    pub state_dir: PathBuf,
    pub engine: String,
    pub mcp: PathBuf,
    pub vfkit: PathBuf,
    pub iso: PathBuf,
    pub official_chat: bool,
    pub pupu_chat: bool,
    pub chat_capabilities: bool,
    /// Explicit opt-in for BC-044 cold recovery (PuPu chat mode only).
    pub cold_resume: bool,
}
type GenericProcessSlot = (String, Arc<Process>, tokio::task::JoinHandle<()>);
pub struct AcpSessions {
    /// SHA-256 of this Host executable, read once at startup.
    host_sha256: String,
    process: RwLock<Arc<Process>>,
    process_config: ProcessConfig,
    generic_processes: Mutex<HashMap<String, GenericProcessSlot>>,
    generic_sessions: Mutex<HashSet<String>>,
    root: PathBuf,
    engine: String,
    mcp: PathBuf,
    vfkit: PathBuf,
    iso: PathBuf,
    official_chat: bool,
    pupu_chat: bool,
    chat_capabilities: bool,
    cold_resume: bool,
    labs: Mutex<HashMap<String, Arc<crate::tool_lab::ChatLab>>>,
    generic_labs: Mutex<HashMap<String, Arc<crate::generic_broker::GenericToolLab>>>,
    _lock: File,
    state: Mutex<State>,
    admission: Mutex<()>,
    can_load: bool,
    /// Session updates observed for a generic chat while no run of that chat was
    /// running, i.e. native history replayed by `session/load`. They are counted
    /// for evidence and never attributed to a run, approval or receipt.
    load_replay: Mutex<HashMap<String, Value>>,
    /// Lifecycle of every start that has not been recorded as a run, and of
    /// every Stop that ended one, by run ID. All transitions are synchronous.
    starts: StartRegistry,
    /// Serializes Stop requests without depending on admission.
    /// Per-run Stop serialization for recorded runs, so repeated Stops of one
    /// run are idempotent while Stops of different runs never wait on each other.
    cancel_locks: std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
}
/// Phase of a start before its run is recorded. The dispatch fence and Stop
/// both transition the same entry under one synchronous lock, so a Stop that
/// reports success and a dispatch are mutually exclusive by construction.
#[derive(Debug, PartialEq)]
enum StartPhase {
    /// Registered, waiting for admission.
    Queued,
    /// Holding admission, doing pre-dispatch native work.
    Admitted,
    /// Passed the fence: the run is recorded; Stop uses the run.
    Dispatched,
    /// Stop accepted; the start is unwinding and computing cleanup.
    Cancelling,
    /// Final Stop result (also a tombstone for a run never seen).
    Cancelled(Value),
}
struct StartEntry {
    chat: String,
    /// Insertion order, for evicting the oldest final Stop record.
    order: u64,
    phase: StartPhase,
    cancel: tokio::sync::watch::Sender<bool>,
    /// Process group of the owned ACP process, published from inside spawn.
    group: Arc<std::sync::Mutex<Option<u32>>>,
}
enum Registered {
    Fresh(tokio::sync::watch::Receiver<bool>),
    /// Same chat and run already in flight or recorded: proceed unregistered
    /// (identical retries are answered by run-identity replay). While the
    /// original is still pending, the duplicate follows its Stop signal.
    /// Carries the original's Stop signal and its registration order, so the
    /// duplicate follows exactly that registration and no later one.
    Duplicate(Option<(tokio::sync::watch::Receiver<bool>, u64)>),
    Refused(&'static str),
}
#[derive(Debug, PartialEq)]
enum StopDecision {
    Result(Value),
    Wait,
    UseRun,
    Refused(&'static str),
}
#[derive(Default)]
struct StartRegistry {
    entries: std::sync::Mutex<HashMap<String, StartEntry>>,
    order: std::sync::atomic::AtomicU64,
    /// Final Stop records evicted from `entries`, kept for the Host's lifetime
    /// in compact form (128-bit run ID and chat digests + outcome code, about
    /// 40 bytes each) so an evicted run ID is still refused and still answers
    /// its Stop idempotently. Locked only while `entries` is held.
    archive: std::sync::Mutex<HashMap<u128, (u128, u8)>>,
}
const STOP_OUTCOMES: [(&str, &str, &str); 4] = [
    ("cancelled", "confirmed", "unchanged"),
    ("cancelled", "not_applicable", "unchanged"),
    ("unknown", "unconfirmed", "unchanged"),
    // Also the fallback for any result not listed: never decode to "unchanged".
    ("unknown", "unconfirmed", "unknown"),
];
fn short_digest(text: &str) -> u128 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    u128::from_be_bytes(digest[..16].try_into().expect("16 bytes"))
}
fn encode_outcome(result: &Value) -> u8 {
    STOP_OUTCOMES
        .iter()
        .position(|(status, cleanup, effects)| *result == cancel_response(status, cleanup, effects))
        .map_or(3, |index| index as u8)
}
fn decode_outcome(code: u8) -> Value {
    let (status, cleanup, effects) = STOP_OUTCOMES[usize::from(code).min(3)];
    cancel_response(status, cleanup, effects)
}
impl StartRegistry {
    fn next_order(&self) -> u64 {
        self.order
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    /// Make room for one more final Stop record (never removes `keep`); the
    /// evicted record moves to the compact archive, it is never forgotten.
    fn evict_oldest_final(&self, entries: &mut HashMap<String, StartEntry>, keep: &str) {
        let is_final = |rid: &String, e: &StartEntry| {
            rid != keep && matches!(e.phase, StartPhase::Cancelled(_))
        };
        let finals = entries.iter().filter(|(r, e)| is_final(r, e)).count();
        if finals < MAX_STOP_TOMBSTONES {
            return;
        }
        if let Some(oldest) = entries
            .iter()
            .filter(|(r, e)| is_final(r, e))
            .min_by_key(|(_, e)| e.order)
            .map(|(rid, _)| rid.clone())
            && let Some(entry) = entries.remove(&oldest)
            && let StartPhase::Cancelled(result) = &entry.phase
        {
            self.archive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    short_digest(&oldest),
                    (short_digest(&entry.chat), encode_outcome(result)),
                );
        }
    }
    /// Whether a registered start for `rid` is still pending (not yet sealed
    /// or dispatched).
    /// Test helper: whether a followed signal's sender is gone.
    #[cfg(test)]
    fn has_changed_or_closed(&self, signal: &mut tokio::sync::watch::Receiver<bool>) -> bool {
        signal.has_changed().is_err()
    }
    fn pending(&self, rid: &str, order: u64) -> bool {
        self.lock().get(rid).is_some_and(|entry| {
            entry.order == order
                && matches!(
                    entry.phase,
                    StartPhase::Queued | StartPhase::Admitted | StartPhase::Cancelling
                )
        })
    }
    /// Archived final Stop record for `rid`: Ok(result) for its chat,
    /// Err(conflict) for another chat, None if never archived.
    fn archived(&self, rid: &str, chat: &str) -> Option<Result<Value, &'static str>> {
        let archive = self.archive.lock().unwrap_or_else(|e| e.into_inner());
        archive.get(&short_digest(rid)).map(|(owner, code)| {
            if *owner == short_digest(chat) {
                Ok(decode_outcome(*code))
            } else {
                Err("run identity conflict")
            }
        })
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, StartEntry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// `recorded`: whether the run already exists (caller holds the state lock).
    fn register(&self, rid: &str, chat: &str, recorded: bool) -> Registered {
        let mut entries = self.lock();
        match entries.get(rid) {
            Some(entry) if entry.chat != chat => Registered::Refused("run identity conflict"),
            Some(StartEntry {
                phase: StartPhase::Cancelled(_) | StartPhase::Cancelling,
                ..
            }) => Registered::Refused(CANCELLED_BEFORE_DISPATCH),
            Some(entry) => Registered::Duplicate(Some((entry.cancel.subscribe(), entry.order))),
            None if recorded => Registered::Duplicate(None),
            None if self.archived(rid, chat).is_some() => match self.archived(rid, chat) {
                Some(Err(conflict)) => Registered::Refused(conflict),
                _ => Registered::Refused(CANCELLED_BEFORE_DISPATCH),
            },
            None => {
                let (cancel, receiver) = tokio::sync::watch::channel(false);
                entries.insert(
                    rid.to_owned(),
                    StartEntry {
                        chat: chat.to_owned(),
                        order: self.next_order(),
                        phase: StartPhase::Queued,
                        cancel,
                        group: Arc::new(std::sync::Mutex::new(None)),
                    },
                );
                Registered::Fresh(receiver)
            }
        }
    }
    /// Queued -> Admitted; false if a Stop already took it.
    fn admit(&self, rid: &str) -> bool {
        match self.lock().get_mut(rid) {
            Some(entry) if entry.phase == StartPhase::Queued => {
                entry.phase = StartPhase::Admitted;
                true
            }
            Some(_) => false,
            None => true,
        }
    }
    /// The dispatch fence (caller holds the state lock and records the run
    /// before releasing it). Admitted -> Dispatched; false if stopped.
    fn fence(&self, rid: &str) -> bool {
        let mut entries = self.lock();
        match entries.get_mut(rid) {
            Some(entry) if entry.phase == StartPhase::Admitted => {
                entry.phase = StartPhase::Dispatched;
                true
            }
            Some(_) => false,
            // An unregistered start passes only if no Stop record exists for
            // this run ID at all, including archived ones.
            None => !self
                .archive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&short_digest(rid)),
        }
    }
    fn group(&self, rid: &str) -> Option<Arc<std::sync::Mutex<Option<u32>>>> {
        self.lock().get(rid).map(|entry| entry.group.clone())
    }
    #[cfg(test)]
    fn queued(&self, rid: &str) -> bool {
        self.lock()
            .get(rid)
            .is_some_and(|entry| entry.phase == StartPhase::Queued)
    }
    #[cfg(test)]
    fn cancelling(&self, rid: &str) -> bool {
        self.lock()
            .get(rid)
            .is_some_and(|entry| entry.phase == StartPhase::Cancelling)
    }
    /// Cancelling -> Cancelled(result).
    fn complete_cancel(&self, rid: &str, result: Value) {
        let mut entries = self.lock();
        if entries
            .get(rid)
            .is_some_and(|entry| entry.phase == StartPhase::Cancelling)
        {
            self.evict_oldest_final(&mut entries, rid);
            if let Some(entry) = entries.get_mut(rid) {
                entry.phase = StartPhase::Cancelled(result);
            }
        }
    }
    /// Atomically end a registered start. If a Stop took it at any point
    /// (including while the start was already failing on its own), record the
    /// Stop result and report `true`; otherwise remove the entry.
    /// Atomically close a registered start. If a Stop took it at any point
    /// (including while the start was already failing on its own) the entry
    /// stays `Cancelling` and `true` is returned: the caller rolls back its
    /// durable state first and only then publishes the Stop result with
    /// `complete_cancel`. Otherwise the entry is removed and `false` returned;
    /// from then on a Stop sees either the recorded run or no run at all.
    fn seal(&self, rid: &str) -> bool {
        let mut entries = self.lock();
        match entries.get(rid).map(|entry| &entry.phase) {
            Some(StartPhase::Cancelling | StartPhase::Cancelled(_)) => true,
            Some(_) => {
                entries.remove(rid);
                false
            }
            None => false,
        }
    }
    /// A start that was not cancelled leaves the registry.
    #[cfg(test)]
    fn finish(&self, rid: &str) {
        let mut entries = self.lock();
        if entries.get(rid).is_some_and(|entry| {
            matches!(
                entry.phase,
                StartPhase::Queued | StartPhase::Admitted | StartPhase::Dispatched
            )
        }) {
            entries.remove(rid);
        }
    }
    fn result(&self, rid: &str, chat: &str) -> Option<Value> {
        match self.lock().get(rid) {
            Some(StartEntry {
                chat: owner,
                phase: StartPhase::Cancelled(result),
                ..
            }) if owner == chat => Some(result.clone()),
            Some(_) => None,
            None => self.archived(rid, chat).and_then(Result::ok),
        }
    }
    /// `recorded`: whether the run exists (caller holds the state lock, so no
    /// fence can record it concurrently).
    fn stop(&self, rid: &str, chat: &str, recorded: bool) -> StopDecision {
        let mut entries = self.lock();
        match entries.get_mut(rid) {
            Some(entry) if entry.chat != chat => StopDecision::Refused("run identity conflict"),
            Some(entry) => match &entry.phase {
                StartPhase::Cancelled(result) => StopDecision::Result(result.clone()),
                StartPhase::Cancelling => StopDecision::Wait,
                StartPhase::Dispatched => StopDecision::UseRun,
                StartPhase::Queued | StartPhase::Admitted => {
                    entry.phase = StartPhase::Cancelling;
                    let _ = entry.cancel.send(true);
                    StopDecision::Wait
                }
            },
            None if recorded => StopDecision::UseRun,
            None if self.archived(rid, chat).is_some() => match self.archived(rid, chat) {
                Some(Ok(result)) => StopDecision::Result(result),
                _ => StopDecision::Refused("run identity conflict"),
            },
            None => {
                // Stop for a run never seen: remember it so a late start of
                // this run ID is refused. Memory stays bounded by evicting the
                // oldest final Stop record; live starts are never evicted.
                self.evict_oldest_final(&mut entries, rid);
                let result = cancel_response("cancelled", "not_applicable", "unchanged");
                let (cancel, _) = tokio::sync::watch::channel(true);
                entries.insert(
                    rid.to_owned(),
                    StartEntry {
                        chat: chat.to_owned(),
                        order: self.next_order(),
                        phase: StartPhase::Cancelled(result.clone()),
                        cancel,
                        group: Arc::new(std::sync::Mutex::new(None)),
                    },
                );
                StopDecision::Result(result)
            }
        }
    }
}
const CANCELLED_BEFORE_DISPATCH: &str = "OPENBOX_CANCELLED_BEFORE_DISPATCH";
/// The run's process was taken by another cleanup path and its exit is not
/// confirmed yet.
const CLEANUP_ELSEWHERE: &str = "OPENBOX_PROCESS_CLEANUP_UNCONFIRMED";
/// Removes a per-run Stop lock from the map when the last Stop using it ends.
struct CancelLockCleanup<'a> {
    locks: &'a std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    rid: &'a str,
    lock: &'a Arc<Mutex<()>>,
}
impl Drop for CancelLockCleanup<'_> {
    fn drop(&mut self) {
        let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        // The map and this Stop hold one reference each; any other holder is a
        // Stop still waiting for the same run.
        if locks
            .get(self.rid)
            .is_some_and(|held| Arc::ptr_eq(held, self.lock) && Arc::strong_count(held) <= 2)
        {
            locks.remove(self.rid);
        }
    }
}
/// Wait until a process group no longer exists (ESRCH), for at most 5 s.
/// One immediate check that a process group no longer exists.
fn process_group_absent(pgid: u32) -> bool {
    let result = unsafe { libc::kill(-(pgid as i32), 0) };
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}
async fn process_group_gone(pgid: u32) -> bool {
    for _ in 0..100 {
        let alive = unsafe { libc::kill(-(pgid as i32), 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
        if !alive {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}
const MAX_STOP_TOMBSTONES: usize = 4096;
fn cancel_response(status: &str, cleanup: &str, effects: &str) -> Value {
    json!({"schema":"openbox.offline.cancel.v1","status":status,"cleanup":cleanup,"effects":effects})
}
struct PendingQuestion {
    rpc_id: Value,
    process: Arc<Process>,
    question: Value,
}
struct State {
    threads: HashMap<String, String>,
    thread_tools: HashMap<String, bool>,
    thread_models: HashMap<String, String>,
    runs: HashMap<String, Value>,
    resumed: HashSet<String>,
    pending: HashMap<String, (Value, String, String)>,
    proposals: HashMap<String, Value>,
    questions: HashMap<String, PendingQuestion>,
    question_calls: HashSet<String>,
    question_used_calls: HashSet<String>,
    question_deliveries: HashMap<String, String>,
    options: HashMap<String, Value>,
    /// Latest settled recoverable generation per chat. Written only when a
    /// generic run completes with confirmed process cleanup; read by cold
    /// recovery instead of searching unordered run records.
    generations: HashMap<String, Value>,
    /// Starts refused by the pre-dispatch gate before a run record existed
    /// (plan H3). Read by the runtime identity answer; never dispatched.
    runtime_refusals: HashMap<String, Value>,
    /// Builder adapter ownership, written before the adapter is spawned and
    /// removed only once its exit is confirmed: chat -> {"run_id", "pgid"}.
    /// While a chat has an entry, no further adapter is spawned for it.
    unconfirmed_exits: HashMap<String, Value>,
    next_seq: u64,
}
fn fail(s: impl ToString) -> String {
    s.to_string()
}
fn codex_image_unsupported(error: &str) -> bool {
    let Some(encoded) = error.strip_prefix("ACP error: ") else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(encoded) else {
        return false;
    };
    value
        == json!({"code":-32600,"message":"Invalid request","data":"The current model does not support image input"})
}
fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn valid_session(s: &str) -> bool {
    s.len() == 36
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}
#[cfg(test)]
use crate::official_auth::official_auth_result;
use crate::official_auth::wait_for_official_auth;
fn official_codex_text_is_model(update: &Value) -> bool {
    !string(update, "messageId").is_empty()
}
fn model_config_id<'a>(session: &'a Value, model: &str) -> Option<&'a str> {
    let options = session.get("configOptions")?.as_array()?;
    let mut matching = options
        .iter()
        .filter(|v| string(v, "category") == "model" && string(v, "type") == "select");
    let candidate = matching.next()?;
    if matching.next().is_some()
        || !candidate["options"]
            .as_array()?
            .iter()
            .any(|v| string(v, "value") == model)
    {
        return None;
    }
    let id = string(candidate, "id");
    (!id.is_empty()).then_some(id)
}
fn same_intent(run: &Value, chat: &str, text: &str, model: Option<&str>) -> bool {
    string(run, "chat_id") == chat
        && string(run, "input_text") == text
        && run.get("model_id").and_then(Value::as_str) == model
}
#[allow(clippy::too_many_arguments)]
fn validate_start(
    official: bool,
    pupu: bool,
    capabilities: bool,
    chat: &str,
    text: &str,
    rid: &str,
    model: Option<&str>,
    tool: Option<&str>,
    skill: Option<&SkillSnapshot>,
) -> Result<(), String> {
    if chat.is_empty()
        || chat.len() > 128
        || text.is_empty()
        || text.len() > 4096
        || model.is_some_and(|m| m.is_empty() || m.len() > 256)
        || (!(official || pupu) && model.is_some())
        || (skill.is_some()
            && (!(pupu || official && capabilities) || !skill.is_some_and(SkillSnapshot::valid)))
        || (tool.is_some()
            && (!(pupu || official && capabilities)
                || !matches!(tool, Some("sha256_bytes" | "__generic__"))))
        || !valid_id(rid)
    {
        return Err("invalid input".into());
    }
    Ok(())
}
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
/// Digest of the complete start binding that run-identity replay compares:
/// text, model, tool, Skill, tool binding (with its scope), reasoning effort
/// and attachments. Chat is compared separately.
#[allow(clippy::too_many_arguments)]
fn intent_digest(
    text: &str,
    model: Option<&str>,
    tool: Option<&str>,
    skill: &Value,
    tool_binding: &Value,
    reasoning_effort: Option<&str>,
    attachments: &Value,
) -> String {
    use sha2::{Digest, Sha256};
    let encoded = serde_json::to_vec(&json!([
        text,
        model,
        tool,
        skill,
        tool_binding,
        reasoning_effort,
        attachments
    ]))
    .unwrap_or_default();
    format!("{:x}", Sha256::digest(encoded))
}
/// A gate refusal is the original outcome of its run ID: the same request
/// gets the same refusal, any other request is a conflict, and repaired
/// assets never turn the ID into a new dispatch.
fn refusal_outcome(s: &State, rid: &str, chat: &str, intent: &str) -> Option<String> {
    let r = s.runtime_refusals.get(rid)?;
    Some(
        if string(r, "chat_id") == chat && string(r, "intent_sha256") == intent {
            string(r, "code").to_owned()
        } else {
            "run identity conflict".to_owned()
        },
    )
}
/// Dispatch status proven by the prompt request's own outcome: only a
/// correlated successful response confirms the adapter received it.
fn dispatch_after_prompt(result: &Result<Value, String>) -> Option<&'static str> {
    result.as_ref().ok().map(|_| "observed")
}
#[derive(Debug)]
enum Commit {
    NotWritten(String),
    Uncertain(String),
}
impl Commit {
    fn message(&self) -> &str {
        match self {
            Commit::NotWritten(m) | Commit::Uncertain(m) => m,
        }
    }
}
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum SaveFault {
    BeforeReplace,
    AfterReplace,
}
#[cfg(test)]
static SAVE_FAULTS: std::sync::Mutex<Vec<(PathBuf, String, SaveFault)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
static TEST_ORPHANS: std::sync::Mutex<Vec<Arc<Process>>> = std::sync::Mutex::new(Vec::new());
#[cfg(test)]
fn keep_orphan(slot: Option<GenericProcessSlot>) {
    if let Some((_, process, task)) = slot {
        task.abort();
        TEST_ORPHANS.lock().unwrap().push(process);
    }
}
#[cfg(test)]
type Pause = (
    String,
    String,
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);
#[cfg(test)]
static TEST_PAUSES: std::sync::Mutex<Vec<Pause>> = std::sync::Mutex::new(Vec::new());
/// Test target only: stop at `point` for run `rid` until the test resumes.
#[cfg(test)]
fn pause_at(
    point: &str,
    rid: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    TEST_PAUSES
        .lock()
        .unwrap()
        .push((point.to_owned(), rid.to_owned(), reached_tx, resume_rx));
    (reached_rx, resume_tx)
}
#[cfg(test)]
async fn test_pause(point: &str, rid: &str) {
    let pause = {
        let mut pauses = TEST_PAUSES.lock().unwrap();
        pauses
            .iter()
            .position(|(p, r, _, _)| p == point && r == rid)
            .map(|i| pauses.remove(i))
    };
    if let Some((_, _, reached, resume)) = pause {
        let _ = reached.send(());
        let _ = resume.await;
    }
}
/// Test target only: fail the next save with this label under this root.
#[cfg(test)]
fn inject_save_fault(root: &std::path::Path, label: &str, fault: SaveFault) {
    SAVE_FAULTS
        .lock()
        .unwrap()
        .push((root.to_path_buf(), label.to_owned(), fault));
}
#[cfg(test)]
fn take_save_fault(root: &std::path::Path, label: &str) -> Option<SaveFault> {
    let mut faults = SAVE_FAULTS.lock().unwrap();
    let i = faults
        .iter()
        .position(|(r, l, _)| r == root && l == label)?;
    Some(faults.remove(i).2)
}
/// The run's own adapter process was not confirmed gone.
fn cleanup_unconfirmed(r: &Value) -> bool {
    string(r, "process_cleanup") == "unconfirmed"
        || r["cancel_result"]["cleanup"] == "unconfirmed"
        || string(r, "error") == "process cleanup unconfirmed"
}
/// A run that is settled and confirmed never dispatched, whose own adapter
/// process (if it had one) was confirmed gone.
fn settled_undispatched(r: &Value) -> bool {
    string(r, "dispatch") == "none"
        && string(r, "state") == "failed"
        && (string(r, "tool_id") != "__generic__" || r["cancel_result"]["cleanup"] == "confirmed")
}
/// Checks the last configuration read-back before dispatch: the fixed mode
/// (where it is read back at all), and the model and effort that were set.
fn final_config_refusal(
    mode_read_back: bool,
    mode: &str,
    effective: &Value,
    model: Option<&str>,
    effort: Option<&str>,
) -> Option<&'static str> {
    if mode_read_back && effective["mode"] != mode {
        return Some(MODE_UNAVAILABLE);
    }
    if model.is_some_and(|m| effective["model"] != m) {
        return Some("OPENBOX_MODEL_UNAVAILABLE");
    }
    if effort.is_some_and(|e| effective["reasoning_effort"] != e) {
        return Some("OPENBOX_EFFORT_UNAVAILABLE");
    }
    None
}
/// Pre-dispatch refusal: the effective mode could not be established.
const MODE_UNAVAILABLE: &str = "OPENBOX_MODE_UNAVAILABLE";
fn valid_runtime_refusal(r: &Value) -> bool {
    r.as_object().is_some_and(|m| {
        let mut keys: Vec<_> = m.keys().map(String::as_str).collect();
        keys.sort_unstable();
        keys == [
            "chat_id",
            "checked_at_unix_ms",
            "code",
            "engine",
            "intent_sha256",
            "mismatched_roles",
        ]
    }) && matches!(
        string(r, "code"),
        crate::offline_acp_process::RUNTIME_IDENTITY_MISMATCH
            | crate::offline_acp_process::PROTOCOL_UNSUPPORTED
            | MODE_UNAVAILABLE
    ) && r["mismatched_roles"].as_array().is_some_and(|a| {
        a.iter()
            .all(|x| matches!(x.as_str(), Some("adapter" | "cli" | "runtime" | "helper")))
    })
}
fn host_executable_sha256() -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let exe = std::env::current_exe().map_err(fail)?;
    let bytes = fs::read(exe).map_err(fail)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
fn runtime_answer(s: &State, rid: &str, chat: &str) -> Value {
    let mut out =
        json!({"schema":"openbox.offline.runtime.v1","chat_id":chat,"run_id":rid,"record":"found"});
    if let Some(run) = s.runs.get(rid).filter(|r| string(r, "chat_id") == chat) {
        out["dispatch"] = match string(run, "dispatch") {
            "none" => json!({"status":"none"}),
            "observed" => {
                json!({"status":"observed","observed_at_unix_ms":run["dispatch_observed_at_unix_ms"]})
            }
            // `unknown`, or a record written before this field existed.
            _ => json!({"status":"unknown"}),
        };
        let runtime = &run["runtime"];
        let complete = [
            "verified_at_unix_ms",
            "host",
            "engine",
            "components",
            "protocol",
            "agent",
            "effective",
            "capabilities",
        ]
        .iter()
        .all(|k| runtime.get(*k).is_some_and(|v| !v.is_null()));
        out["identity"] = if complete {
            json!({"status":"verified","verified_at_unix_ms":runtime["verified_at_unix_ms"],"host":runtime["host"],"engine":runtime["engine"],"components":runtime["components"],"protocol":runtime["protocol"],"agent":runtime["agent"],"effective":runtime["effective"],"capabilities":runtime["capabilities"]})
        } else {
            json!({"status":"unconfirmed","reason":"OPENBOX_RUNTIME_UNCONFIRMED"})
        };
        return out;
    }
    if let Some(r) = s
        .runtime_refusals
        .get(rid)
        .filter(|r| string(r, "chat_id") == chat)
    {
        out["identity"] = json!({"status":"refused","code":r["code"],"checked_at_unix_ms":r["checked_at_unix_ms"],"engine":r["engine"],"mismatched_roles":r["mismatched_roles"]});
        out["dispatch"] = json!({"status":"none"});
        if owns_unconfirmed_exit(s, rid, chat) {
            out["process"] = json!({"cleanup":"unconfirmed"});
        }
        return out;
    }
    let mut out = json!({"schema":"openbox.offline.runtime.v1","chat_id":chat,"run_id":rid,"record":"not_found"});
    // No run record, but this run ID started an adapter whose exit is not
    // confirmed: it is still being cleaned up, unlike a run never started.
    if owns_unconfirmed_exit(s, rid, chat) {
        out["process"] = json!({"cleanup":"unconfirmed"});
    }
    out
}
/// The journal binds this run ID, with no run record, to another chat: an
/// adapter ownership or a recorded refusal. Start and Stop refuse it before
/// touching the start registry.
fn journal_binds_elsewhere(s: &State, rid: &str, chat: &str) -> bool {
    !s.runs.contains_key(rid)
        && (s
            .unconfirmed_exits
            .iter()
            .any(|(c, owner)| string(owner, "run_id") == rid && c != chat)
            || s.runtime_refusals
                .get(rid)
                .is_some_and(|r| string(r, "chat_id") != chat))
}
/// A Builder spawn for this chat is refused: an earlier adapter's exit is
/// not confirmed.
fn builder_spawn_blocked(s: &State, chat: &str) -> bool {
    s.unconfirmed_exits.contains_key(chat)
        || s.runs.values().any(|r| {
            string(r, "chat_id") == chat
                && string(r, "tool_id") == "__generic__"
                && cleanup_unconfirmed(r)
        })
}
/// This run ID started an adapter for the chat whose exit is not confirmed.
fn owns_unconfirmed_exit(s: &State, rid: &str, chat: &str) -> bool {
    s.unconfirmed_exits
        .get(chat)
        .is_some_and(|owner| string(owner, "run_id") == rid)
}
#[allow(clippy::too_many_arguments)]
fn admit_start(
    s: &State,
    official: bool,
    pupu: bool,
    chat: &str,
    text: &str,
    rid: &str,
    model: Option<&str>,
    tool: Option<&str>,
    skill: &Value,
) -> Result<Option<Value>, String> {
    if let Some(r) = s.runs.get(rid) {
        if !same_intent(r, chat, text, model)
            || r.get("tool_id").and_then(Value::as_str) != tool
            || r.get("skill").cloned().unwrap_or(Value::Null) != *skill
        {
            return Err("run identity conflict".into());
        }
        return Ok(Some(json!({"run_id":rid,"thread_id":r["thread_id"]})));
    }
    if (pupu || official)
        && s.threads.contains_key(chat)
        && s.thread_tools.get(chat).copied().unwrap_or(false) != tool.is_some()
        || official
            && tool == Some("sha256_bytes")
            && s.runs.values().any(|r| string(r, "chat_id") == chat)
    {
        return Err("OPENBOX_TOOL_SELECTION_UNAVAILABLE".into());
    }
    if s.runs.values().any(|r| {
        string(r, "chat_id") == chat
            && matches!(
                string(r, "state"),
                "starting" | "running" | "approval" | "unknown"
            )
    }) {
        return Err("chat busy".into());
    }
    Ok(None)
}
const FIXTURE_DIGEST: &str = "27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726";
fn valid_arguments(engine: &str, args: &Value) -> bool {
    let request = string(args, "request_id");
    let valid_request = if engine == "codex" {
        request.strip_prefix("fixture-").is_some_and(valid_id)
    } else {
        request.len() == 16
            && request
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    args.as_object().is_some_and(|v| v.len() == 3)
        && valid_request
        && string(args, "fixture_digest") == FIXTURE_DIGEST
        && string(args, "input_base64") == "YWJj"
}
fn valid_pupu_args(args: &Value) -> bool {
    use base64::{Engine, engine::general_purpose::STANDARD};
    args.as_object().is_some_and(|map| map.len() == 1)
        && args
            .get("input_base64")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() <= 5464 && STANDARD.decode(s).is_ok_and(|b| b.len() <= 4096))
}
fn valid_receipt(receipt: &Value, args: &Value) -> bool {
    receipt.is_object()
        && string(receipt, "request_id") == string(args, "request_id")
        && !string(receipt, "request_id").is_empty()
        && string(receipt, "status") == "completed"
        && string(receipt, "scope") == "passive_callable_fixture_only"
        && string(receipt, "fixture") == "sha256_bytes"
        && receipt["fixture_revision"] == json!(1)
        && string(receipt, "fixture_digest") == FIXTURE_DIGEST
        && receipt["input_bytes"] == json!(3)
        && string(receipt, "algorithm") == "sha256"
        && string(receipt, "digest")
            == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
}
fn recognized_official_tool_initial(engine: &str, update: &Value) -> bool {
    if string(update, "sessionUpdate") != "tool_call" || string(update, "toolCallId").is_empty() {
        return false;
    }
    if engine == "codex" {
        let raw = &update["rawInput"];
        string(raw, "server") == "pupu_callable"
            && string(raw, "tool") == "sha256_bytes"
            && valid_pupu_args(&raw["arguments"])
    } else {
        string(update, "title") == "pupu_callable: sha256_bytes"
            && string(update, "name") == "mcp__pupu_callable__sha256_bytes"
            && update
                .pointer("/_meta/claudeCode/toolName")
                .and_then(Value::as_str)
                == Some("mcp__pupu_callable__sha256_bytes")
            && update["rawInput"].as_object().is_some_and(|v| v.is_empty())
    }
}
fn recognized_official_tool_update(engine: &str, update: &Value, known: bool) -> bool {
    if !known
        || string(update, "sessionUpdate") != "tool_call_update"
        || string(update, "toolCallId").is_empty()
    {
        return false;
    }
    if engine == "claude" {
        if update
            .pointer("/_meta/claudeCode/toolName")
            .and_then(Value::as_str)
            != Some("mcp__pupu_callable__sha256_bytes")
        {
            return false;
        }
        if !update["rawInput"].is_null() && !valid_pupu_args(&update["rawInput"]) {
            return false;
        }
    } else if !update["rawInput"].is_null() {
        return false;
    }
    true
}
fn generic_tool_name(run: &Value, name: &str) -> bool {
    run["tool_binding"]["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| string(t, "name") == name))
}
fn generic_initial(engine: &str, u: &Value, run: &Value) -> bool {
    if string(u, "sessionUpdate") != "tool_call" || string(u, "toolCallId").is_empty() {
        return false;
    }
    if engine == "codex" {
        let raw = &u["rawInput"];
        string(raw, "server") == "pupu_tools"
            && generic_tool_name(run, string(raw, "tool"))
            && raw["arguments"].is_object()
    } else {
        let name = string(u, "name");
        let Some(tool) = name.strip_prefix("mcp__pupu_tools__") else {
            return false;
        };
        generic_tool_name(run, tool)
            && string(u, "title") == format!("pupu_tools: {tool}")
            && u.pointer("/_meta/claudeCode/toolName")
                .and_then(Value::as_str)
                == Some(name)
            && u["rawInput"].as_object().is_some_and(|x| x.is_empty())
    }
}
fn generic_update(engine: &str, u: &Value, run: &Value, proposal: Option<&Value>) -> bool {
    if string(u, "sessionUpdate") != "tool_call_update"
        || string(u, "toolCallId").is_empty()
        || proposal.is_none()
    {
        return false;
    }
    if engine == "codex" {
        u["rawInput"].is_null()
    } else {
        let name = u
            .pointer("/_meta/claudeCode/toolName")
            .and_then(Value::as_str)
            .unwrap_or("");
        name.strip_prefix("mcp__pupu_tools__")
            .is_some_and(|n| generic_tool_name(run, n))
            && proposal.is_some_and(|p| string(p, "name") == name)
            && (u["rawInput"].is_null() || u["rawInput"].is_object())
    }
}
fn generic_claude_permission(run: &Value, tool: &Value, proposal: Option<&Value>) -> bool {
    let title = string(tool, "title");
    title.strip_prefix("pupu_tools: ").is_some_and(|name| {
        generic_tool_name(run, name)
            && proposal.is_some_and(|p| string(p, "name") == format!("mcp__pupu_tools__{name}"))
    }) && tool["rawInput"].is_object()
}
fn all_allowed_receipts_present(run: &Value) -> bool {
    run["approval_history"].as_array().is_some_and(|history| {
        history.iter().all(|a| {
            string(a, "decision") != "allow" || valid_receipt(&a["receipt"], &a["arguments"])
        })
    })
}
const RECOVERY_CONTRACT: &str = "openbox.cold-recovery.v1";
const RESTART_REQUIRED: &str = "OPENBOX_TOOL_SESSION_RESTART_REQUIRED";
/// Key-sorted copy of a JSON value. Workspace feature unification can enable
/// serde_json's `preserve_order`, so serialization order is not otherwise fixed.
fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k.clone(), canonical_json(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}
fn value_digest(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical_json(value)).unwrap_or_default())
    )
}
fn run_seq(run: &Value) -> Option<u64> {
    run.get("seq").and_then(Value::as_u64)
}
fn chat_session_meta() -> Value {
    json!({"claudeCode":{"options":{"tools":["AskUserQuestion"],"settingSources":[],"allowDangerouslySkipPermissions":false}}})
}
fn generic_permission_mode(engine: &str) -> &'static str {
    if engine == "claude" {
        "default"
    } else {
        "read-only"
    }
}
/// Effective native configuration as read back from the adapter's own
/// `configOptions` after it applied the requested values.
fn effective_config(options: &Value) -> Value {
    let current = |matches: &dyn Fn(&Value) -> bool| {
        let found: Vec<_> = options["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| matches(v))
            .collect();
        match found.as_slice() {
            [one] => one["currentValue"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map_or(Value::Null, |v| json!(v)),
            _ => Value::Null,
        }
    };
    json!({
        "mode": current(&|v| string(v, "id") == "mode"),
        "model": current(&|v| v["category"] == "model" && v["type"] == "select"),
        "reasoning_effort": crate::session_config::reasoning_option(options)
            .map_or(Value::Null, |o| o["current_value"].clone()),
    })
}
/// Immutable identity a completed generic session is recoverable under. Every
/// field is either fixed by this Host build, re-derived from the private state
/// root, or supplied by the closed binding and Skill snapshot of the request.
fn recovery_identity(
    engine: &str,
    root: &std::path::Path,
    binding: &crate::generic_broker::ToolBinding,
    skill: &Value,
) -> Result<Value, String> {
    let closure = crate::offline_acp_process::pinned_closure(engine).ok_or(RESTART_REQUIRED)?;
    let state_root = fs::canonicalize(root).map_err(|_| RESTART_REQUIRED)?;
    let state_root = state_root.to_str().ok_or(RESTART_REQUIRED)?;
    let tools = serde_json::to_value(&binding.tools).map_err(fail)?;
    Ok(json!({
        "schema": "openbox.cold-recovery.identity.v1",
        "contract": RECOVERY_CONTRACT,
        "host_mode": "pupu_chat",
        "engine": engine,
        "closure": closure,
        "principal": {"uid": unsafe { libc::getuid() }, "state_root": state_root},
        "native_config": {
            "permission_mode": generic_permission_mode(engine),
            "cwd": root.join("work"),
            "session_meta": chat_session_meta(),
            "mcp_server": "pupu_tools",
        },
        "skill": skill,
        "tools": {
            "schema": binding.schema,
            "revision": binding.revision,
            "scope_digest": binding.scope_digest,
            "tools_sha256": value_digest(&tools),
        },
    }))
}
/// A completed run becomes a recovery generation only with a full identity and
/// a read-back mode and model. A missing read-back would make the later
/// equality check vacuous (null == null). Reasoning effort may be null: the
/// adapter then exposes no effort option, which is itself what is compared.
fn recoverable(run: &Value) -> bool {
    string(run, "state") == "completed"
        && run["recovery_identity"].is_object()
        && run["effective_config"]["mode"].is_string()
        && run["effective_config"]["model"].is_string()
        && run_seq(run).is_some()
}
fn generation_digest(run: &Value) -> String {
    value_digest(
        &json!({"identity":run["recovery_identity"],"effective_config":run["effective_config"]}),
    )
}
fn validate_recovery_state(s: &State) -> Result<(), String> {
    let mut seen = HashSet::new();
    for run in s.runs.values() {
        if let Some(seq) = run.get("seq") {
            let seq = seq
                .as_u64()
                .filter(|n| *n > 0 && *n <= s.next_seq)
                .ok_or("invalid run sequence")?;
            if !seen.insert(seq) {
                return Err("invalid run sequence".into());
            }
        }
    }
    for (chat, generation) in &s.generations {
        let run = s
            .runs
            .get(string(generation, "run_id"))
            .ok_or("invalid recovery generation")?;
        if generation.as_object().is_none_or(|g| g.len() != 4)
            || generation["generation"].as_u64().is_none_or(|n| n == 0)
            || string(run, "chat_id") != chat
            || !recoverable(run)
            || string(run, "tool_id") != "__generic__"
            || run.get("seq") != generation.get("seq")
            || generation["identity_digest"] != json!(generation_digest(run))
        {
            return Err("invalid recovery generation".into());
        }
    }
    Ok(())
}
/// Select the run a cold recovery must match: the chat's latest settled
/// generation, and only if no later run of that chat exists. Never searches an
/// unordered map for "some" earlier run.
fn cold_generation(s: &State, chat: &str) -> Result<(Value, Value), String> {
    let generation = s.generations.get(chat).ok_or(RESTART_REQUIRED)?;
    let run = s
        .runs
        .get(string(generation, "run_id"))
        .ok_or(RESTART_REQUIRED)?;
    // A later run that provably sent nothing to the native session does not
    // change it; any other later run (failed after dispatch, unknown, running)
    // means the generation is no longer the latest settled native state.
    let latest = s
        .runs
        .values()
        .filter(|r| string(r, "chat_id") == chat)
        .filter(|r| !(string(r, "state") == "failed" && r["no_request_sent"] == true))
        .filter_map(run_seq)
        .max();
    if latest.is_none()
        || latest != run_seq(run)
        || string(run, "chat_id") != chat
        || !recoverable(run)
        || generation["identity_digest"] != json!(generation_digest(run))
    {
        return Err(RESTART_REQUIRED.into());
    }
    Ok((generation.clone(), run.clone()))
}
impl AcpSessions {
    pub async fn new(config: SessionConfig) -> Result<Arc<Self>, String> {
        let root = &config.state_dir;
        if !root.is_absolute()
            || root
                .symlink_metadata()
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
        {
            return Err(fail("invalid state directory"));
        }
        if !root.exists() {
            fs::create_dir_all(root).map_err(fail)?;
            fs::set_permissions(root, fs::Permissions::from_mode(0o700)).map_err(fail)?;
        }
        let md = fs::metadata(root).map_err(fail)?;
        if !md.is_dir() || md.uid() != unsafe { libc::getuid() } || md.mode() & 0o077 != 0 {
            return Err(fail("state directory must be private"));
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root.join("host.lock"))
            .map_err(fail)?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(fail("state already locked"));
        }
        for d in ["work", "binding-home"] {
            let p = root.join(d);
            if !p.exists() {
                fs::create_dir(&p).map_err(fail)?;
                fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).map_err(fail)?;
            }
            let m = fs::symlink_metadata(&p).map_err(fail)?;
            if !m.is_dir() || m.uid() != unsafe { libc::getuid() } || m.mode() & 0o077 != 0 {
                return Err(fail("invalid private directory"));
            }
        }
        let marker = root.join("engine");
        let marker_value = if config.pupu_chat {
            format!("pupu-chat:{}", config.engine)
        } else {
            config.engine.clone()
        };
        let statefile = root.join("state.json");
        if marker.exists() {
            if marker
                .symlink_metadata()
                .map_err(fail)?
                .file_type()
                .is_symlink()
                || fs::read_to_string(&marker).map_err(fail)? != marker_value
            {
                return Err(fail("state engine mismatch"));
            }
        } else {
            if statefile.exists() {
                return Err(fail("missing state engine binding"));
            }
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&marker)
                .and_then(|mut f| {
                    f.write_all(marker_value.as_bytes())?;
                    f.sync_all()
                })
                .map_err(fail)?;
        }
        let mut state = State {
            threads: HashMap::new(),
            thread_tools: HashMap::new(),
            thread_models: HashMap::new(),
            runs: HashMap::new(),
            resumed: HashSet::new(),
            pending: HashMap::new(),
            proposals: HashMap::new(),
            questions: HashMap::new(),
            question_calls: HashSet::new(),
            question_used_calls: HashSet::new(),
            question_deliveries: HashMap::new(),
            options: HashMap::new(),
            generations: HashMap::new(),
            runtime_refusals: HashMap::new(),
            unconfirmed_exits: HashMap::new(),
            next_seq: 0,
        };
        if statefile.exists() {
            if statefile
                .symlink_metadata()
                .map_err(fail)?
                .file_type()
                .is_symlink()
            {
                return Err(fail("invalid state binding"));
            }
            let v: Value =
                serde_json::from_slice(&fs::read(&statefile).map_err(fail)?).map_err(fail)?;
            if v.get("version") != Some(&json!(1)) {
                return Err(fail("invalid state version"));
            }
            state.threads =
                serde_json::from_value(v.get("threads").cloned().ok_or("invalid threads")?)
                    .map_err(fail)?;
            state.thread_tools =
                serde_json::from_value(v.get("thread_tools").cloned().unwrap_or(json!({})))
                    .map_err(fail)?;
            state.thread_models =
                serde_json::from_value(v.get("thread_models").cloned().unwrap_or(json!({})))
                    .map_err(fail)?;
            if state
                .thread_tools
                .keys()
                .any(|chat| !state.threads.contains_key(chat))
            {
                return Err(fail("invalid tool binding"));
            }
            state.runs = serde_json::from_value(v.get("runs").cloned().ok_or("invalid runs")?)
                .map_err(fail)?;
            let mut unique = HashSet::new();
            for (chat, sid) in &state.threads {
                if chat.is_empty()
                    || chat.len() > 128
                    || !valid_session(sid)
                    || !unique.insert(sid.clone())
                {
                    return Err(fail("invalid thread binding"));
                }
            }
            for (id, run) in &mut state.runs {
                let chat = string(run, "chat_id");
                let sid = string(run, "thread_id");
                // A settled, confirmed-undispatched run may keep the session
                // it was admitted on after its chat moved to a fresh one, as
                // long as no other chat owns that session.
                let undispatched = settled_undispatched(run)
                    && valid_session(sid)
                    && !state.threads.iter().any(|(c, t)| t == sid && c != chat);
                if !valid_id(id)
                    || (state.threads.get(chat).map(String::as_str) != Some(sid) && !undispatched)
                    || !matches!(
                        string(run, "state"),
                        "starting" | "running" | "approval" | "completed" | "failed" | "unknown"
                    )
                {
                    return Err(fail("invalid run binding"));
                }
                if matches!(string(run, "state"), "starting" | "running")
                    && string(run, "dispatch") == "none"
                {
                    // The write-ahead `unknown` never reached the journal, so
                    // the prompt was never sent: settled as failed, and the
                    // chat stays free for a new run ID. A record without
                    // `dispatch` (older Host) is still treated as uncertain.
                    run["state"] = json!("failed");
                    run["error"] = json!("OPENBOX_NOT_DISPATCHED");
                    run["approval"] = Value::Null;
                } else if matches!(string(run, "state"), "starting" | "running" | "approval") {
                    run["state"] = json!("unknown");
                    run["error"] = json!("host restarted while operation outcome was uncertain");
                    run["approval"] = Value::Null;
                }
            }
            state.next_seq = serde_json::from_value(v.get("next_seq").cloned().unwrap_or(json!(0)))
                .map_err(fail)?;
            state.generations =
                serde_json::from_value(v.get("generations").cloned().unwrap_or(json!({})))
                    .map_err(fail)?;
            state.runtime_refusals =
                serde_json::from_value(v.get("runtime_refusals").cloned().unwrap_or(json!({})))
                    .map_err(fail)?;
            state.unconfirmed_exits =
                serde_json::from_value(v.get("unconfirmed_exits").cloned().unwrap_or(json!({})))
                    .map_err(fail)?;
            if state.unconfirmed_exits.iter().any(|(chat, owner)| {
                chat.is_empty()
                    || chat.len() > 128
                    || !valid_id(string(owner, "run_id"))
                    || !(owner["pgid"].is_null() || owner["pgid"].as_u64().is_some_and(|p| p > 1))
            }) {
                return Err(fail("invalid unconfirmed exit"));
            }
            // One owner per run ID, and never a run ID the journal binds to
            // another chat through a run or a refusal.
            let mut owners = HashSet::new();
            for (chat, owner) in &state.unconfirmed_exits {
                let id = string(owner, "run_id");
                if !owners.insert(id.to_owned())
                    || state
                        .runs
                        .get(id)
                        .is_some_and(|r| string(r, "chat_id") != chat)
                    || state
                        .runtime_refusals
                        .get(id)
                        .is_some_and(|r| string(r, "chat_id") != chat)
                {
                    return Err(fail("conflicting unconfirmed exit"));
                }
            }
            // An owner whose process group is confirmed gone (ESRCH) is
            // released; any other stays and keeps the chat from spawning.
            // That includes an owner with no recorded group: a claim alone
            // does not prove that nothing was spawned.
            state.unconfirmed_exits.retain(|_, owner| {
                !owner["pgid"]
                    .as_u64()
                    .is_some_and(|pgid| process_group_absent(pgid as u32))
            });
            // A Stop that was still cleaning up when the Host went away never
            // confirmed the exit.
            for run in state.runs.values_mut() {
                if run.get("cancel_pending").is_some() {
                    run.as_object_mut().map(|o| o.remove("cancel_pending"));
                    if run.get("cancel_result").is_none() {
                        run["cancel_result"] = cancel_response("unknown", "unconfirmed", "unknown");
                    }
                }
            }
            if state.runtime_refusals.iter().any(|(id, r)| {
                !valid_id(id) || !valid_runtime_refusal(r) || state.runs.contains_key(id)
            }) {
                return Err(fail("invalid runtime refusal"));
            }
            validate_recovery_state(&state)?;
        }
        let process_config = config.process.clone();
        let (process, rx) = Process::spawn(config.process).await.map_err(fail)?;
        let process = Arc::new(process);
        let can_load = process
            .capabilities
            .pointer("/agentCapabilities/loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let this = Arc::new(Self {
            host_sha256: host_executable_sha256()?,
            process: RwLock::new(process.clone()),
            process_config,
            generic_processes: Mutex::new(HashMap::new()),
            generic_sessions: Mutex::new(HashSet::new()),
            root: config.state_dir,
            engine: config.engine,
            mcp: config.mcp,
            vfkit: config.vfkit,
            iso: config.iso,
            official_chat: config.official_chat,
            pupu_chat: config.pupu_chat,
            chat_capabilities: config.chat_capabilities,
            cold_resume: config.pupu_chat && config.cold_resume,
            labs: Mutex::new(HashMap::new()),
            generic_labs: Mutex::new(HashMap::new()),
            _lock: lock,
            state: Mutex::new(state),
            admission: Mutex::new(()),
            can_load,
            load_replay: Mutex::new(HashMap::new()),
            starts: StartRegistry::default(),
            cancel_locks: std::sync::Mutex::new(HashMap::new()),
        });
        {
            let s = this.state.lock().await;
            this.save(&s)?;
        }
        let me = this.clone();
        tokio::spawn(async move { me.events(rx, process, None).await });
        Ok(this)
    }
    /// Takes this run's own adapter process out of its chat slot and shuts
    /// it down. `None`: the slot held no process of this run. `Some(true)`:
    /// its process group is confirmed gone.
    async fn take_generic_process(&self, chat: &str, rid: &str) -> Option<bool> {
        #[cfg(test)]
        if take_save_fault(&self.root, "cleanup").is_some() {
            // The slot is emptied but the exit is never confirmed; the test
            // keeps the process to shut it down itself.
            keep_orphan(self.generic_processes.lock().await.remove(chat));
            return Some(false);
        }
        let slot = {
            let mut slots = self.generic_processes.lock().await;
            if slots.get(chat).is_some_and(|(id, _, _)| id == rid) {
                slots.remove(chat)
            } else {
                None
            }
        };
        let (_, process, task) = slot?;
        task.abort();
        let _ = task.await;
        let gone = process.shutdown().await.is_ok();
        if gone {
            self.release_exit(chat, rid).await;
        }
        Some(gone)
    }
    /// Cleans up this run's own adapter process. `Ok` only when this call
    /// confirmed the exit, or the run's ownership was already released by
    /// whoever did. If another path holds the process (taken from the slot,
    /// still exiting), the exit is not confirmed here.
    async fn cleanup_generic_process(&self, chat: &str, rid: &str) -> Result<(), String> {
        #[cfg(test)]
        if take_save_fault(&self.root, "cleanup").is_some() {
            keep_orphan(self.generic_processes.lock().await.remove(chat));
            return Err("injected cleanup failure".into());
        }
        let slot = {
            let mut slots = self.generic_processes.lock().await;
            if slots.get(chat).is_some_and(|(id, _, _)| id == rid) {
                slots.remove(chat)
            } else {
                None
            }
        };
        let Some((_, process, task)) = slot else {
            return if self.owns_exit(chat, rid).await {
                Err(CLEANUP_ELSEWHERE.into())
            } else {
                Ok(())
            };
        };
        #[cfg(test)]
        test_pause("cleanup_slot_taken", rid).await;
        task.abort();
        let _ = task.await;
        process
            .shutdown()
            .await
            .map_err(|_| "OPENBOX_TOOL_SESSION_RESTART_REQUIRED".to_owned())?;
        self.release_exit(chat, rid).await;
        Ok(())
    }
    /// Every Builder spawn (fresh, warm continuation or cold recovery) passes
    /// here: no second adapter while an earlier one of this chat is live or
    /// its exit was never confirmed.
    async fn check_builder_spawn(&self, chat: &str) -> Result<(), String> {
        // A previous run that is still winding down holds the slot: the chat
        // is busy, retry later.
        if self.generic_processes.lock().await.contains_key(chat) {
            return Err("chat busy".into());
        }
        let s = self.state.lock().await;
        if builder_spawn_blocked(&s, chat) {
            return Err(RESTART_REQUIRED.into());
        }
        Ok(())
    }
    /// Re-checks and writes the adapter ownership, right before the OS
    /// spawn: if this write does not land, nothing is spawned.
    async fn claim_builder_spawn(&self, chat: &str, rid: &str) -> Result<(), String> {
        if self.generic_processes.lock().await.contains_key(chat) {
            return Err("chat busy".into());
        }
        let mut s = self.state.lock().await;
        if builder_spawn_blocked(&s, chat) {
            return Err(RESTART_REQUIRED.into());
        }
        s.unconfirmed_exits
            .insert(chat.to_owned(), json!({"run_id":rid,"pgid":null}));
        match self.commit(&s, "spawn_claim") {
            Ok(()) => Ok(()),
            Err(Commit::NotWritten(error)) => {
                s.unconfirmed_exits.remove(chat);
                Err(error)
            }
            Err(Commit::Uncertain(error)) => {
                // The claim may or may not survive a restart: spawn nothing,
                // and take the claim back only if that write is confirmed;
                // otherwise keep it.
                s.unconfirmed_exits.remove(chat);
                if self.commit(&s, "spawn_unclaim").is_err() {
                    s.unconfirmed_exits
                        .insert(chat.to_owned(), json!({"run_id":rid,"pgid":null}));
                }
                Err(error)
            }
        }
    }
    /// Every Stop answer for a run ID with no run record passes here, read
    /// when the answer is returned: while the journal still holds this run
    /// ID's adapter ownership for the chat (its exit was never confirmed,
    /// for example a claim left by an earlier attempt), the answer is
    /// unknown/unconfirmed, never a start that did not happen.
    async fn stop_owned_result(&self, rid: &str, chat: &str, result: Value) -> Value {
        let state = self.state.lock().await;
        if !state.runs.contains_key(rid)
            && owns_unconfirmed_exit(&state, rid, chat)
            && result["cleanup"] != "unconfirmed"
        {
            return cancel_response("unknown", "unconfirmed", "unchanged");
        }
        result
    }
    /// The one way a start registers: under the state lock, a run ID the
    /// journal binds to another chat is refused before the registry is
    /// touched.
    async fn register_start(&self, rid: &str, chat: &str) -> Registered {
        let state = self.state.lock().await;
        if journal_binds_elsewhere(&state, rid, chat) {
            return Registered::Refused("run identity conflict");
        }
        self.starts
            .register(rid, chat, state.runs.contains_key(rid))
    }
    /// Whether this run ID still holds the chat's adapter ownership.
    async fn owns_exit(&self, chat: &str, rid: &str) -> bool {
        self.state
            .lock()
            .await
            .unconfirmed_exits
            .get(chat)
            .is_some_and(|owner| string(owner, "run_id") == rid)
    }
    /// Releases the chat's adapter ownership held by this run ID, once its
    /// process exit is confirmed. If the release cannot be saved, the
    /// journal keeps the ownership and a restart stays conservative.
    async fn release_exit(&self, chat: &str, rid: &str) {
        let mut s = self.state.lock().await;
        if s.unconfirmed_exits
            .get(chat)
            .is_some_and(|owner| string(owner, "run_id") == rid)
        {
            s.unconfirmed_exits.remove(chat);
            let _ = self.save(&s);
        }
    }
    fn save(&self, s: &State) -> Result<(), String> {
        self.commit(s, "state").map_err(|e| e.message().to_owned())
    }
    /// Saves the journal and says how far the save got: `NotWritten` means
    /// state.json still holds the previous journal; `Uncertain` means the new
    /// journal replaced it but the directory sync failed, so a restart may
    /// read either one.
    fn commit(&self, s: &State, label: &str) -> Result<(), Commit> {
        #[cfg(test)]
        let fault = take_save_fault(&self.root, label);
        #[cfg(not(test))]
        let _ = label;
        #[cfg(test)]
        if fault == Some(SaveFault::BeforeReplace) {
            return Err(Commit::NotWritten("injected save failure".into()));
        }
        self.write_journal(s).map_err(Commit::NotWritten)?;
        #[cfg(test)]
        if fault == Some(SaveFault::AfterReplace) {
            return Err(Commit::Uncertain("injected sync failure".into()));
        }
        File::open(&self.root)
            .and_then(|f| f.sync_all())
            .map_err(|e| Commit::Uncertain(e.to_string()))
    }
    fn write_journal(&self, s: &State) -> Result<(), String> {
        let data = json!({"version":1,"threads":s.threads,"thread_tools":s.thread_tools,"thread_models":s.thread_models,"runs":s.runs,"generations":s.generations,"runtime_refusals":s.runtime_refusals,"unconfirmed_exits":s.unconfirmed_exits,"next_seq":s.next_seq});
        let mut tmp = tempfile::Builder::new()
            .prefix(".state-")
            .tempfile_in(&self.root)
            .map_err(fail)?;
        tmp.as_file_mut()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(fail)?;
        serde_json::to_writer(&mut tmp, &data).map_err(fail)?;
        tmp.as_file().sync_all().map_err(fail)?;
        tmp.persist(self.root.join("state.json")).map_err(fail)?;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        self: &Arc<Self>,
        chat: &str,
        text: &str,
        rid: &str,
        model_id: Option<&str>,
        tool_id: Option<&str>,
        skill: Option<SkillSnapshot>,
        tool_binding: Option<crate::generic_broker::ToolBinding>,
        reasoning_effort: Option<&str>,
        prompt_parts: Vec<crate::prompt_parts::PromptPart>,
    ) -> Result<Value, String> {
        // Register before waiting for admission: a start queued behind another
        // chat's long recovery must still be stoppable.
        // A duplicate of a pending start follows that exact registration's
        // Stop signal instead of waiting for admission. Whenever the followed
        // registration leaves the pending phases (dispatched, sealed, or its
        // signal is gone) the duplicate re-evaluates its own registration from
        // scratch, so it never follows a stale signal or a later registration
        // by accident, and it never loops without making progress.
        let mut left: Option<u64> = None;
        let (cancelled_rx, registered) = loop {
            if left.is_some() {
                // Re-evaluating after the followed registration left: yield so
                // this loop always makes progress against other tasks.
                tokio::task::yield_now().await;
            }
            let registration = self.register_start(rid, chat).await;
            match registration {
                Registered::Fresh(receiver) => break (Some(receiver), true),
                Registered::Duplicate(None) => break (None, false),
                Registered::Refused(error) => return Err(error.into()),
                // The same registration we just saw leave pending is still
                // there (it can only be a recorded, dispatched run): stop
                // following and continue unregistered (run-identity replay).
                Registered::Duplicate(Some((_, order))) if left == Some(order) => {
                    break (None, false);
                }
                Registered::Duplicate(Some((mut original, order))) => loop {
                    let guard = tokio::select! {
                        guard = self.admission.lock() => Some(guard),
                        signal = original.wait_for(|c| *c) => {
                            if signal.is_ok() {
                                return Err(CANCELLED_BEFORE_DISPATCH.into());
                            }
                            // Signal gone: the original left; re-evaluate.
                            None
                        }
                    };
                    if *original.borrow() {
                        return Err(CANCELLED_BEFORE_DISPATCH.into());
                    }
                    // Won admission while the original is still queued: yield
                    // it back (FIFO, the original goes next) and keep following.
                    let keep_following = guard.is_some() && self.starts.pending(rid, order);
                    drop(guard);
                    if !keep_following {
                        left = Some(order);
                        break;
                    }
                    tokio::task::yield_now().await;
                },
            }
        };
        let mut cancel_wait = cancelled_rx.clone();
        let guard = tokio::select! {
            guard = self.admission.lock() => Some(guard),
            _ = async { cancel_wait.as_mut().expect("registered").wait_for(|c| *c).await }, if registered => None,
        };
        let Some(_guard) = guard.filter(|_| !registered || self.starts.admit(rid)) else {
            // Stopped while queued: nothing was started.
            self.starts.complete_cancel(
                rid,
                cancel_response("cancelled", "not_applicable", "unchanged"),
            );
            return Err(CANCELLED_BEFORE_DISPATCH.into());
        };
        // A duplicate that queued behind its original: once admitted, if the
        // original is gone without recording a run, this start is the only
        // one for the run ID and registers itself so Stop reaches it.
        let (cancelled_rx, registered) = if registered {
            (cancelled_rx, true)
        } else {
            let again = self.register_start(rid, chat).await;
            match again {
                Registered::Fresh(receiver) => {
                    if !self.starts.admit(rid) {
                        // Stopped between re-registration and admission.
                        self.starts.complete_cancel(
                            rid,
                            cancel_response("cancelled", "not_applicable", "unchanged"),
                        );
                        return Err(CANCELLED_BEFORE_DISPATCH.into());
                    }
                    (Some(receiver), true)
                }
                Registered::Duplicate(_) => (None, false),
                Registered::Refused(error) => return Err(error.into()),
            }
        };
        let result = self
            .start_admitted(
                cancelled_rx,
                chat,
                text,
                rid,
                model_id,
                tool_id,
                skill,
                tool_binding,
                reasoning_effort,
                prompt_parts,
            )
            .await;
        let (result, cancel_outcome, had_thread) = result;
        if !registered {
            return result;
        }
        // One atomic transition: a Stop that arrived at any point before this,
        // even while a failing start was still cleaning up, is honored.
        if !self.starts.seal(rid) {
            return result;
        }
        if result.is_ok() {
            // Unreachable: Stop can only take a start before the fence.
            self.starts
                .complete_cancel(rid, cancel_response("unknown", "unconfirmed", "unknown"));
            return result;
        }
        // Roll back durable state before the Stop result becomes visible.
        let mut state = self.state.lock().await;
        let mut rollback = Ok(());
        if !had_thread && state.threads.remove(chat).is_some() {
            state.generations.remove(chat);
            state.thread_tools.remove(chat);
            state.thread_models.remove(chat);
            state.resumed.remove(chat);
            state.options.remove(chat);
            rollback = self.save(&state);
        }
        drop(state);
        self.starts.complete_cancel(
            rid,
            if rollback.is_ok() {
                cancel_outcome
            } else {
                cancel_response("unknown", "unconfirmed", "unchanged")
            },
        );
        rollback?;
        Err(CANCELLED_BEFORE_DISPATCH.into())
    }
    #[allow(clippy::too_many_arguments)]
    async fn start_admitted(
        self: &Arc<Self>,
        cancelled_rx: Option<tokio::sync::watch::Receiver<bool>>,
        chat: &str,
        text: &str,
        rid: &str,
        model_id: Option<&str>,
        tool_id: Option<&str>,
        skill: Option<SkillSnapshot>,
        tool_binding: Option<crate::generic_broker::ToolBinding>,
        reasoning_effort: Option<&str>,
        prompt_parts: Vec<crate::prompt_parts::PromptPart>,
    ) -> (Result<Value, String>, Value, bool) {
        let registered = cancelled_rx.is_some();
        let mut cancel_wait = cancelled_rx;
        let existed = self.generic_processes.lock().await.contains_key(chat);
        let (had_thread, prior_owner) = {
            let s = self.state.lock().await;
            (
                s.threads.contains_key(chat),
                owns_unconfirmed_exit(&s, rid, chat),
            )
        };
        #[cfg(test)]
        test_pause("after_slot_snapshot", rid).await;
        // Stop before the dispatch fence drops the start at its current await
        // (process spawn, session/load or a config RPC). A dropped owned
        // process kills its process group; it is verified below.
        let result = tokio::select! {
            result = self.start_inner(
                chat,
                text,
                rid,
                model_id,
                tool_id,
                skill,
                tool_binding,
                reasoning_effort,
                prompt_parts,
            ) => result,
            _ = async { cancel_wait.as_mut().expect("registered").wait_for(|c| *c).await }, if registered => Err(CANCELLED_BEFORE_DISPATCH.into()),
        };
        let had_slot = self
            .generic_processes
            .lock()
            .await
            .get(chat)
            .is_some_and(|(run, _, _)| run == rid);
        #[cfg(test)]
        test_pause("after_had_slot", rid).await;
        let mut cleanup = Ok(());
        // Clean up by the run's own process ownership at failure time, not
        // by the slot snapshot taken before admission: another run's process
        // may have exited in between and this run may own the slot now.
        if result.is_err() && (had_slot || !existed) {
            if let Some(lab) = self.generic_labs.lock().await.remove(chat) {
                lab.finish().await;
            }
            if had_slot {
                cleanup = self.cleanup_generic_process(chat, rid).await;
            }
        }
        // The Stop result this start would report if a Stop took it; used
        // only if the registry says so when the start settles.
        let spawned = self
            .starts
            .group(rid)
            .and_then(|group| *group.lock().unwrap_or_else(|e| e.into_inner()));
        let outcome = if had_slot {
            if cleanup.is_ok() {
                cancel_response("cancelled", "confirmed", "unchanged")
            } else {
                cancel_response("unknown", "unconfirmed", "unchanged")
            }
        } else if let Some(pgid) = spawned {
            // Dropped or failed between spawn and ownership registration: the
            // process Drop killed the group; confirm it is gone.
            if process_group_gone(pgid).await {
                cancel_response("cancelled", "confirmed", "unchanged")
            } else {
                cancel_response("unknown", "unconfirmed", "unchanged")
            }
        } else {
            cancel_response("cancelled", "not_applicable", "unchanged")
        };
        // A failed start keeps the ownership written before its spawn unless
        // its own adapter is confirmed gone (or was never started). An
        // ownership this start found already there (an earlier attempt of
        // the same run ID) is not this start's to release: this start spawned
        // nothing, so it confirms nothing about that earlier adapter.
        if result.is_err() && outcome["cleanup"] != "unconfirmed" && !prior_owner {
            self.release_exit(chat, rid).await;
        }
        let result = match cleanup {
            Err(error) if result.is_err() => Err(error),
            _ => result,
        };
        (result, outcome, had_thread)
    }
    #[allow(clippy::too_many_arguments)]
    async fn start_inner(
        self: &Arc<Self>,
        chat: &str,
        text: &str,
        rid: &str,
        model_id: Option<&str>,
        tool_id: Option<&str>,
        skill: Option<SkillSnapshot>,
        tool_binding: Option<crate::generic_broker::ToolBinding>,
        reasoning_effort: Option<&str>,
        prompt_parts: Vec<crate::prompt_parts::PromptPart>,
    ) -> Result<Value, String> {
        let (attachment_prompt, attachment_metadata) = crate::prompt_parts::prepare(&prompt_parts)?;
        if attachment_prompt
            .iter()
            .any(|part| part["type"] == "resource")
            && self.engine != "claude"
        {
            return Err("OPENBOX_ATTACHMENT_INVALID".into());
        }
        if !attachment_prompt.is_empty() && !(self.official_chat || self.pupu_chat) {
            return Err("OPENBOX_ATTACHMENT_INVALID".into());
        }
        if reasoning_effort.is_some() && model_id.is_none() {
            return Err("OPENBOX_EFFORT_UNAVAILABLE".into());
        }
        if reasoning_effort.is_some_and(|v| {
            v.is_empty() || v.len() > 256 || !(self.official_chat || self.pupu_chat)
        }) {
            return Err("OPENBOX_EFFORT_UNAVAILABLE".into());
        }
        if tool_binding.is_some()
            && (tool_id.is_some()
                || !(self.pupu_chat || self.official_chat && self.chat_capabilities)
                || !tool_binding.as_ref().is_some_and(|b| b.valid()))
        {
            return Err("invalid tool binding".into());
        }
        let tool_id = if tool_binding.is_some() {
            Some("__generic__")
        } else {
            tool_id
        };
        validate_start(
            self.official_chat,
            self.pupu_chat,
            self.chat_capabilities,
            chat,
            text,
            rid,
            model_id,
            tool_id,
            skill.as_ref(),
        )?;
        if let Some(snapshot) = &skill
            && let (Some(resources), Some(scripts), Some(digest)) = (
                &snapshot.resources,
                &snapshot.scripts,
                &snapshot.bundle_digest,
            )
        {
            let has_tool = |name: &str| {
                tool_binding.as_ref().is_some_and(|binding| {
                    binding.tools.iter().any(|tool| {
                        tool.name == name
                            && tool.toolkit_id == "openbox.skill"
                            && tool.description.contains(digest)
                    })
                })
            };
            if !resources.is_empty() && !has_tool("skill_resource_read")
                || !scripts.is_empty() && !has_tool("skill_script_run")
            {
                return Err("OPENBOX_SKILL_UNAVAILABLE".into());
            }
        }
        let skill_metadata = skill
            .as_ref()
            .map(SkillSnapshot::metadata)
            .unwrap_or(Value::Null);
        let skill_projection = skill.as_ref().map(SkillSnapshot::projection);
        let intent = intent_digest(
            text,
            model_id,
            tool_id,
            &skill_metadata,
            &serde_json::to_value(&tool_binding).map_err(fail)?,
            reasoning_effort,
            &attachment_metadata,
        );
        {
            let s = self.state.lock().await;
            if let Some(outcome) = refusal_outcome(&s, rid, chat, &intent) {
                return Err(outcome);
            }
            if let Some(existing) = s.runs.get(rid)
                && (existing.get("tool_binding").cloned().unwrap_or(Value::Null)
                    != serde_json::to_value(&tool_binding).map_err(fail)?
                    || existing.get("reasoning_effort").and_then(Value::as_str) != reasoning_effort
                    || existing.get("attachments").cloned().unwrap_or(json!([]))
                        != attachment_metadata)
            {
                return Err("run identity conflict".into());
            }
            if let Some(binding) = tool_binding.as_ref() {
                if !s.runs.contains_key(rid)
                    && s.runs
                        .values()
                        .any(|r| r["tool_binding"]["binding_id"] == binding.binding_id)
                {
                    return Err("run identity conflict".into());
                }
                if s.threads.contains_key(chat) {
                    // Compare against the chat's most recent generic run. Runs
                    // recorded before sequencing existed sort first (seq 0), with
                    // the run id as a stable tie-break.
                    let previous = s
                        .runs
                        .iter()
                        .filter(|(_, r)| {
                            string(r, "chat_id") == chat && string(r, "tool_id") == "__generic__"
                        })
                        .max_by_key(|(id, r)| (run_seq(r).unwrap_or(0), id.as_str()))
                        .map(|(_, r)| r)
                        .ok_or("OPENBOX_TOOL_SELECTION_UNAVAILABLE")?;
                    let old = &previous["tool_binding"];
                    if old["revision"] != binding.revision
                        || old["tools"] != serde_json::to_value(&binding.tools).map_err(fail)?
                        || old["scope_digest"]
                            != serde_json::to_value(&binding.scope_digest).map_err(fail)?
                    {
                        return Err("OPENBOX_TOOL_SELECTION_UNAVAILABLE".into());
                    }
                }
            }
            if let Some(replay) = admit_start(
                &s,
                self.official_chat,
                self.pupu_chat,
                chat,
                text,
                rid,
                model_id,
                tool_id,
                &skill_metadata,
            )? {
                let mut replay = replay;
                replay["effective_reasoning_effort"] = s.runs[rid]
                    .get("effective_reasoning_effort")
                    .cloned()
                    .unwrap_or(Value::Null);
                return Ok(replay);
            }
        }
        if tool_binding.is_some() {
            // A Builder chat whose every run is confirmed never dispatched
            // (dispatch `none`, settled) has an empty native session: nothing
            // to resume, so a new run ID starts a fresh session instead of a
            // rebind or a cold recovery. The earlier runs keep their own
            // session ID, so their records still answer by run ID.
            // The old adapter must be proven gone first: no live process slot
            // for the chat, and every generic run's recorded cleanup confirmed.
            let live = self.generic_processes.lock().await.contains_key(chat);
            let mut s = self.state.lock().await;
            let empty = !live
                && s.threads.contains_key(chat)
                && s.runs
                    .values()
                    .filter(|r| string(r, "chat_id") == chat)
                    .all(settled_undispatched);
            if empty {
                s.threads.remove(chat);
                s.generations.remove(chat);
                s.thread_tools.remove(chat);
                s.thread_models.remove(chat);
                s.resumed.remove(chat);
                s.options.remove(chat);
                drop(s);
                self.generic_sessions.lock().await.remove(chat);
            }
        }
        let rebind = tool_binding.is_some() && self.state.lock().await.threads.contains_key(chat);
        // A rebind whose chat is not owned by this Host instance is a cold
        // recovery: the native session was created by an earlier Host process.
        let cold = if rebind && !self.generic_sessions.lock().await.contains(chat) {
            let s = self.state.lock().await;
            let binding = tool_binding.as_ref().ok_or(RESTART_REQUIRED)?;
            if !self.cold_resume_supported()
                || binding.schema != "openbox.tools.binding.v2"
                || binding.scope_digest.is_none()
            {
                return Err(RESTART_REQUIRED.into());
            }
            let (generation, prior) = cold_generation(&s, chat)?;
            let requested = recovery_identity(&self.engine, &self.root, binding, &skill_metadata)?;
            let effective = &prior["effective_config"];
            if requested != prior["recovery_identity"]
                || model_id.is_some_and(|m| effective["model"] != m)
                || reasoning_effort.is_some_and(|e| effective["reasoning_effort"] != e)
            {
                return Err(RESTART_REQUIRED.into());
            }
            Some((generation, prior))
        } else {
            None
        };
        let pinned_model = if rebind && model_id.is_none() && cold.is_none() {
            Some(
                self.state
                    .lock()
                    .await
                    .thread_models
                    .get(chat)
                    .cloned()
                    .ok_or("OPENBOX_MODEL_UNAVAILABLE")?,
            )
        } else {
            None
        };
        let cold_config = cold
            .as_ref()
            .map(|(_, prior)| prior["effective_config"].clone());
        let cold_model = cold_config
            .as_ref()
            .and_then(|c| c["model"].as_str().map(str::to_owned));
        let cold_effort = cold_config
            .as_ref()
            .and_then(|c| c["reasoning_effort"].as_str().map(str::to_owned));
        let selected_model = model_id
            .or(cold_model.as_deref())
            .or(pinned_model.as_deref());
        let effort_target = reasoning_effort.or(cold_effort.as_deref());
        let process = if tool_binding.is_some() {
            // Every Builder spawn (fresh, warm continuation or cold recovery)
            // passes here: no second adapter while an earlier one of this chat
            // is live or its exit was never confirmed.
            // Checked here before any spawn work, and again under the same
            // lock as the claim right before the spawn.
            self.check_builder_spawn(chat).await?;
            let mut process_config = self.process_config.clone();
            process_config.owned_broker = true;
            let group = self
                .starts
                .group(rid)
                .unwrap_or_else(|| Arc::new(std::sync::Mutex::new(None)));
            // The adapter is exec'd only after its process group is durable
            // next to the ownership, so a Host that dies during initialize
            // leaves a group a restart can check. A refused write (not
            // written or not proven durable) never execs the adapter; the
            // ownership stays and keeps the chat blocked.
            let me = self.clone();
            let claimer = self.clone();
            let (claim_chat, claim_rid) = (chat.to_owned(), rid.to_owned());
            let owner_chat = chat.to_owned();
            #[cfg(test)]
            let pause_rid = rid.to_owned();
            let claim: crate::offline_acp_process::GateStep<'static, ()> = Box::new(move |()| {
                Box::pin(async move { claimer.claim_builder_spawn(&claim_chat, &claim_rid).await })
            });
            let durable: crate::offline_acp_process::GateStep<'static, u32> =
                Box::new(move |pid| {
                    Box::pin(async move {
                        let mut s = me.state.lock().await;
                        let Some(owner) = s.unconfirmed_exits.get_mut(&owner_chat) else {
                            return Err(RESTART_REQUIRED.to_owned());
                        };
                        owner["pgid"] = json!(pid);
                        match me.commit(&s, "spawn_pgid") {
                            Ok(()) => {
                                #[cfg(test)]
                                {
                                    drop(s);
                                    test_pause("after_spawn_pgid", &pause_rid).await;
                                }
                                Ok(())
                            }
                            // state.json still holds the claim with no group.
                            Err(Commit::NotWritten(error)) => {
                                if let Some(owner) = s.unconfirmed_exits.get_mut(&owner_chat) {
                                    owner["pgid"] = Value::Null;
                                }
                                Err(error)
                            }
                            Err(Commit::Uncertain(error)) => Err(error),
                        }
                    })
                });
            let (child, rx) = match Process::spawn_gated(
                process_config,
                Some(&group),
                Some(crate::offline_acp_process::SpawnGate { claim, durable }),
            )
            .await
            {
                Ok(spawned) => spawned,
                Err(error) => {
                    if let Some((code, roles)) = crate::offline_acp_process::gate_refusal(&error) {
                        self.record_runtime_refusal(chat, rid, &intent, code, roles)
                            .await?;
                        return Err(code.into());
                    }
                    return Err("OPENBOX_TOOL_SESSION_RESTART_REQUIRED".into());
                }
            };
            if rebind
                && !child
                    .capabilities
                    .pointer("/agentCapabilities/loadSession")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                let _ = child.shutdown().await;
                return Err("OPENBOX_TOOL_SESSION_RESTART_REQUIRED".into());
            }
            let child = Arc::new(child);
            let handler = child.clone();
            let me = self.clone();
            let scope = (chat.to_owned(), rid.to_owned());
            // Take the slot lock first: spawning the event task and recording
            // ownership happen with no await in between, so a dropped start can
            // never leave a detached task holding the process.
            let mut slots = self.generic_processes.lock().await;
            let task = tokio::spawn(async move { me.events(rx, handler, Some(scope)).await });
            slots.insert(chat.to_owned(), (rid.to_owned(), child.clone(), task));
            drop(slots);
            child
        } else {
            self.process.read().await.clone()
        };
        let prompt_caps = &process.capabilities["agentCapabilities"]["promptCapabilities"];
        if attachment_prompt.iter().any(|part| part["type"] == "image")
            && prompt_caps["image"].as_bool() != Some(true)
            || attachment_prompt
                .iter()
                .any(|part| part["type"] == "resource")
                && prompt_caps["embeddedContext"].as_bool() != Some(true)
        {
            return Err("OPENBOX_ATTACHMENT_UNAVAILABLE".into());
        }
        if self.official_chat {
            wait_for_official_auth(
                || process.request("auth/status", json!({})),
                std::time::Duration::from_secs(15),
                std::time::Duration::from_millis(500),
            )
            .await
            .map_err(str::to_owned)?;
        }
        let lab = if (self.pupu_chat || self.official_chat) && tool_id == Some("sha256_bytes") {
            let mut labs = self.labs.lock().await;
            if !labs.contains_key(chat) {
                labs.insert(
                    chat.to_owned(),
                    Arc::new(crate::tool_lab::ChatLab::new().await?),
                );
            }
            labs.get(chat).cloned()
        } else {
            None
        };
        let generic_lab = if let Some(binding) = tool_binding.clone() {
            let lab =
                Arc::new(crate::generic_broker::GenericToolLab::new(chat, rid, binding).await?);
            self.generic_labs
                .lock()
                .await
                .insert(chat.to_owned(), lab.clone());
            Some(lab)
        } else {
            None
        };
        let params = if self.official_chat || self.pupu_chat {
            let servers = lab
                .as_ref()
                .map(|lab| vec![lab.declaration()])
                .or_else(|| generic_lab.as_ref().map(|lab| vec![lab.declaration()]))
                .unwrap_or_default();
            json!({"cwd":self.root.join("work"),"mcpServers":servers,"_meta":chat_session_meta()})
        } else {
            json!({"cwd":self.root.join("work"),"mcpServers":[{"name":"openbox_offline","command":self.mcp,"args":[self.vfkit,self.iso],"env":[]}]})
        };
        let mut session_options = Value::Null;
        let mut native_load: Option<Value> = None;
        let existing = {
            let s = self.state.lock().await;
            s.threads.get(chat).cloned()
        };
        let sid = if let Some(sid) = existing {
            let resumed = { self.state.lock().await.resumed.contains(chat) };
            if !resumed || rebind {
                if !self.can_load {
                    return Err(fail("session load unsupported"));
                }
                let mut p = params.clone();
                p["sessionId"] = json!(sid);
                if generic_lab.is_some() {
                    self.load_replay.lock().await.remove(chat);
                }
                session_options = process.request("session/load", p).await.map_err(|e| {
                    if e == super::offline_acp_process::AUTH_REQUIRED {
                        e
                    } else if rebind {
                        RESTART_REQUIRED.into()
                    } else if self.official_chat {
                        "OPENBOX_PROVIDER_ERROR".into()
                    } else {
                        fail(e)
                    }
                })?;
                if generic_lab.is_some() {
                    // The reader delivers every notification sent before the load
                    // response, through the event task, before the response
                    // resolves; none of them could match a running run.
                    native_load = Some(
                        self.load_replay
                            .lock()
                            .await
                            .remove(chat)
                            .unwrap_or_else(|| json!({})),
                    );
                }
                // Every bound chat already has at least one user turn. An adapter
                // that "loads" a session without replaying any of it has lost or
                // never found the native history (observed with Codex when its
                // history stores are missing). Refuse before any prompt on every
                // generic rebind, warm or cold: a warm turn that continued an
                // empty thread would otherwise become a recoverable generation.
                if rebind
                    && native_load
                        .as_ref()
                        .and_then(|v| v["user_message_chunk"].as_u64())
                        .unwrap_or(0)
                        == 0
                {
                    return Err(RESTART_REQUIRED.into());
                }
                self.state.lock().await.resumed.insert(chat.to_owned());
            }
            sid
        } else {
            let result = process.request("session/new", params).await.map_err(|e| {
                if e == super::offline_acp_process::AUTH_REQUIRED {
                    e
                } else if self.official_chat {
                    "OPENBOX_PROVIDER_ERROR".into()
                } else {
                    fail(e)
                }
            })?;
            session_options = result.clone();
            let sid = string(&result, "sessionId").to_owned();
            if !valid_session(&sid) {
                return Err(fail("invalid session id"));
            }
            let mut s = self.state.lock().await;
            // Checked against every session the journal still names, current
            // or kept by an earlier run, so a saved journal always loads.
            if s.threads.values().any(|v| v == &sid)
                || s.runs.values().any(|r| string(r, "thread_id") == sid)
            {
                return Err(fail("session identity collision"));
            }
            s.threads.insert(chat.to_owned(), sid.clone());
            if self.pupu_chat || self.official_chat {
                s.thread_tools.insert(chat.to_owned(), tool_id.is_some());
            }
            s.resumed.insert(chat.to_owned());
            self.save(&s)?;
            sid
        };
        if session_options.is_null() {
            session_options = self
                .state
                .lock()
                .await
                .options
                .get(chat)
                .cloned()
                .unwrap_or(Value::Null);
        }
        if !session_options.is_null() {
            self.state
                .lock()
                .await
                .options
                .insert(chat.to_owned(), session_options.clone());
        }
        let prepared: Result<(Option<String>, Value), String> = async {
            let mut effective_reasoning_effort: Option<String> = None;
            let setup = if self.pupu_chat || self.official_chat {
                // Apply the fixed permission mode through configOptions so the
                // adapter's resulting value is read back, for both engines. A
                // successful reply whose mode is wrong or missing is refused
                // before any prompt, and the read-back is the run's snapshot.
                let mode = generic_permission_mode(&self.engine);
                process
                    .request(
                        "session/set_config_option",
                        json!({"sessionId":sid,"configId":"mode","value":mode}),
                    )
                    .await
                    .and_then(|v| {
                        if effective_config(&v)["mode"] == mode {
                            session_options = v;
                            Ok(())
                        } else {
                            Err(format!("{mode} mode not accepted"))
                        }
                    })
            } else if self.engine == "claude" {
                process
                    .request(
                        "session/set_mode",
                        json!({"sessionId":sid,"modeId":"default"}),
                    )
                    .await
                    .map(|_| ())
            } else {
                process
                    .request(
                        "session/set_config_option",
                        json!({"sessionId":sid,"configId":"mode","value":"read-only"}),
                    )
                    .await
                    .and_then(|v| {
                        let selected: Vec<_> = v["configOptions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|x| string(x, "id") == "mode")
                            .map(|x| string(x, "currentValue"))
                            .collect();
                        if selected == ["read-only"] {
                            session_options = v;
                            Ok(())
                        } else {
                            Err("read-only mode not accepted".into())
                        }
                    })
            };
            if let Err(e) = setup {
                return Err(if self.official_chat {
                    MODE_UNAVAILABLE.into()
                } else {
                    e.to_string()
                });
            }
            if let Some(model) = selected_model {
                let id =
                    model_config_id(&session_options, model).ok_or("OPENBOX_MODEL_UNAVAILABLE")?;
                let value = process
                    .request(
                        "session/set_config_option",
                        json!({"sessionId":sid,"configId":id,"value":model}),
                    )
                    .await
                    .map_err(|_| "OPENBOX_MODEL_UNAVAILABLE")?;
                let accepted: Vec<_> = value["configOptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| string(v, "id") == id && string(v, "currentValue") == model)
                    .collect();
                if accepted.len() != 1 {
                    return Err("OPENBOX_MODEL_UNAVAILABLE".into());
                }
                self.state
                    .lock()
                    .await
                    .options
                    .insert(chat.to_owned(), value.clone());
                session_options = value;
            }
            if let Some(effort) = effort_target {
                let option = crate::session_config::reasoning_option(&session_options)
                    .ok_or("OPENBOX_EFFORT_UNAVAILABLE")?;
                if !option["options"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|x| x["value"] == effort))
                {
                    return Err("OPENBOX_EFFORT_UNAVAILABLE".into());
                }
                let config = option["id"].as_str().ok_or("OPENBOX_EFFORT_UNAVAILABLE")?;
                let value = process
                    .request(
                        "session/set_config_option",
                        json!({"sessionId":sid,"configId":config,"value":effort}),
                    )
                    .await
                    .map_err(|_| "OPENBOX_EFFORT_UNAVAILABLE")?;
                let accepted = crate::session_config::reasoning_option(&value)
                    .ok_or("OPENBOX_EFFORT_UNAVAILABLE")?;
                if accepted["id"] != config
                    || accepted["current_value"] != effort
                    || selected_model.is_some_and(|model| {
                        let matches: Vec<_> = value["configOptions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|v| {
                                v["category"] == "model"
                                    && v["type"] == "select"
                                    && v["currentValue"] == model
                            })
                            .collect();
                        matches.len() != 1
                    })
                {
                    return Err("OPENBOX_EFFORT_UNAVAILABLE".into());
                }
                self.state
                    .lock()
                    .await
                    .options
                    .insert(chat.to_owned(), value.clone());
                session_options = value;
                effective_reasoning_effort = Some(effort.to_owned());
            }
            let effective = effective_config(&session_options);
            // Each configuration reply replaces the previous read-back, so the
            // last one decides: it must still show the fixed mode and every
            // value that was set before anything is dispatched.
            if let Some(code) = final_config_refusal(
                self.pupu_chat || self.official_chat || self.engine == "codex",
                generic_permission_mode(&self.engine),
                &effective,
                selected_model,
                effective_reasoning_effort.as_deref(),
            ) {
                return Err(if self.official_chat || code != MODE_UNAVAILABLE {
                    code.into()
                } else {
                    format!(
                        "{} mode not accepted",
                        generic_permission_mode(&self.engine)
                    )
                });
            }
            if let Some(expected) = &cold_config
                && effective != *expected
            {
                // Pinned configuration could not be re-established exactly.
                return Err(RESTART_REQUIRED.into());
            }
            Ok((effective_reasoning_effort, effective))
        }
        .await;
        let (effective_reasoning_effort, effective) = match prepared {
            Ok(value) => value,
            Err(error) => {
                if generic_lab.is_some() {
                    if let Some(lab) = self.generic_labs.lock().await.remove(chat) {
                        lab.finish().await;
                    }
                    let mut state = self.state.lock().await;
                    if !rebind && state.threads.get(chat).is_some_and(|id| id == &sid) {
                        state.threads.remove(chat);
                        state.generations.remove(chat);
                        state.thread_tools.remove(chat);
                        state.thread_models.remove(chat);
                        state.resumed.remove(chat);
                        state.options.remove(chat);
                        self.save(&state)?;
                    }
                }
                if error == MODE_UNAVAILABLE {
                    // Nothing was dispatched; keep the refusal as this run
                    // ID's original outcome (identity refused, dispatch none).
                    self.record_runtime_refusal(chat, rid, &intent, MODE_UNAVAILABLE, vec![])
                        .await?;
                }
                return Err(error);
            }
        };
        {
            let mut s = self.state.lock().await;
            // Dispatch fence: with the state lock held, either close the start
            // for pre-dispatch Stop and record the run, or honor a Stop that
            // already arrived. Nothing is sent to the model before this point.
            if !self.starts.fence(rid) {
                return Err(CANCELLED_BEFORE_DISPATCH.into());
            }
            if tool_binding.is_some() {
                let options: Vec<_> = session_options["configOptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v["category"] == "model" && v["type"] == "select")
                    .collect();
                if options.len() == 1
                    && let Some(current) = options[0]["currentValue"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                {
                    s.thread_models.insert(chat.to_owned(), current.to_owned());
                }
            }
            s.next_seq += 1;
            let seq = s.next_seq;
            let identity = match tool_binding.as_ref() {
                Some(binding)
                    if self.pupu_chat
                        && binding.schema == "openbox.tools.binding.v2"
                        && binding.scope_digest.is_some() =>
                {
                    recovery_identity(&self.engine, &self.root, binding, &skill_metadata)?
                }
                _ => Value::Null,
            };
            let cold_recovery = cold.as_ref().map_or(Value::Null, |(generation, _)| {
                json!({"from_generation":generation["generation"],"from_run":generation["run_id"],"identity_digest":generation["identity_digest"]})
            });
            let effective_snapshot = effective.clone();
            s.runs.insert(rid.to_owned(),json!({"seq":seq,"recovery_identity":identity,"effective_config":if tool_binding.is_some() { effective } else { Value::Null },"native_load":native_load,"cold_recovery":cold_recovery,"attachments":attachment_metadata,"skill":skill_metadata,"tool_binding":tool_binding,"tool_id":tool_id,"model_id":model_id,"reasoning_effort":reasoning_effort,"effective_reasoning_effort":effective_reasoning_effort,"chat_id":chat,"input_text":text,"thread_id":sid,"state":if lab.is_none() { "running" } else { "starting" },"text":"","approval":null,"approval_history":[],"question_history":[],"error":null,"receipt":null,"runtime":self.runtime_snapshot(&process.runtime, &effective_snapshot),"dispatch":"none"}));
            self.save(&s)?;
        }
        if let Some(lab) = &lab
            && let Err(error) = lab.start(chat, rid).await
        {
            let mut s = self.state.lock().await;
            let r = s.runs.get_mut(rid).expect("run saved");
            if string(r, "state") != "starting" {
                // A Stop already settled this run; keep its recorded outcome.
                return Err(error);
            }
            r["state"] = json!("failed");
            r["error"] = json!("OPENBOX_TOOL_UNAVAILABLE");
            self.save(&s)?;
            return Err(error);
        }
        // Stop and the write-ahead step serialize on the run's Stop lock
        // (taken before the state lock, in the same order as Stop), so a Stop
        // either settles the run first or sees the cleanup this step reports.
        let run_lock = self
            .cancel_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(rid.to_owned())
            .or_default()
            .clone();
        // Declared before the guard so the guard is released first.
        let stop_cleanup = CancelLockCleanup {
            locks: &self.cancel_locks,
            rid,
            lock: &run_lock,
        };
        #[cfg(test)]
        test_pause("before_write_ahead", rid).await;
        let stop_guard = run_lock.clone().lock_owned().await;
        {
            let mut s = self.state.lock().await;
            let run = s.runs.get_mut(rid).expect("run saved");
            if string(run, "state") == "starting" {
                run["state"] = json!("running");
            }
            if string(run, "state") != "running" {
                // Stopped after the fence and before the prompt: the run is
                // already settled (Unknown, per SEQ-033); never dispatch.
                drop(s);
                if let Some(lab) = self.generic_labs.lock().await.remove(chat) {
                    lab.finish().await;
                }
                return Ok(
                    json!({"run_id":rid,"thread_id":sid,"effective_reasoning_effort":effective_reasoning_effort}),
                );
            }
            // Write-ahead: from here a restart cannot prove the prompt was not
            // sent, so the persisted dispatch is `unknown` until observed.
            run["dispatch"] = json!("unknown");
            if let Err(error) = self.commit(&s, "write_ahead") {
                // Not durable, so the prompt never goes out, and the run is
                // settled instead of left running with no work behind it.
                if let Some(run) = s.runs.get_mut(rid) {
                    run["state"] = json!(if matches!(error, Commit::NotWritten(_)) {
                        "failed"
                    } else {
                        "unknown"
                    });
                    run["error"] = json!("state journal unavailable");
                    if matches!(error, Commit::NotWritten(_)) {
                        // state.json still says `none`, which is the truth.
                        run["dispatch"] = json!("none");
                    }
                    // Replaced but not proven durable: a restart may read
                    // `unknown`, so it stays `unknown` and the run ID only
                    // replays; it is reconciled by ID, never redispatched.
                }
                let generic = s
                    .runs
                    .get(rid)
                    .is_some_and(|r| string(r, "tool_id") == "__generic__");
                drop(s);
                if let Some(lab) = self.generic_labs.lock().await.remove(chat) {
                    lab.finish().await;
                }
                // What a Stop of this run reports: whether the run's own
                // adapter process actually exited. Nothing was sent.
                let result = if !generic {
                    cancel_response("cancelled", "not_applicable", "unchanged")
                } else if self.cleanup_generic_process(chat, rid).await.is_ok() {
                    cancel_response("cancelled", "confirmed", "unchanged")
                } else {
                    cancel_response("unknown", "unconfirmed", "unchanged")
                };
                let mut s = self.state.lock().await;
                if let Some(run) = s.runs.get_mut(rid) {
                    if result["cleanup"] == "unconfirmed" {
                        run["error"] = json!("process cleanup unconfirmed");
                    }
                    run["cancel_result"] = result;
                }
                let _ = self.save(&s);
                drop(s);
                drop(stop_guard);
                drop(stop_cleanup);
                return Err(error.message().to_owned());
            }
        }
        // The guard stays held until the first prompt frame is written, so a
        // Stop either wins before the write-ahead (and nothing is sent) or
        // runs after the frame was handed to the adapter (effects unknown).
        drop(stop_cleanup);
        let has_images = attachment_prompt.iter().any(|part| part["type"] == "image");
        let mut prompt = vec![json!({"type":"text","text":text})];
        prompt.extend(attachment_prompt);
        if let Some(projection) = skill_projection {
            prompt.push(json!({"type":"text","text":projection}));
        }
        let me = self.clone();
        let (rid, sid, chat) = (rid.to_owned(), sid.to_owned(), chat.to_owned());
        if generic_lab.is_some() {
            self.generic_sessions.lock().await.insert(chat.to_owned());
        }
        let out = json!({"run_id":rid,"thread_id":sid,"effective_reasoning_effort":effective_reasoning_effort});
        tokio::spawn(async move {
            let waiting = Arc::new(AtomicBool::new(false));
            let watcher_waiting = waiting.clone();
            let watcher_me = me.clone();
            let watcher_chat = chat.clone();
            let watcher_run = rid.clone();
            let watcher_generic = generic_lab.clone();
            let watcher_lab = lab.clone();
            let watcher = tokio::spawn(async move {
                loop {
                    let question_or_native_approval = {
                        let state = watcher_me.state.lock().await;
                        state.questions.contains_key(&watcher_run)
                            || state
                                .question_deliveries
                                .values()
                                .any(|run| run == &watcher_run)
                            || state
                                .runs
                                .get(&watcher_run)
                                .is_some_and(|run| !run["approval"].is_null())
                    };
                    let generic_approval = if let Some(generic) = &watcher_generic {
                        generic
                            .poll(&watcher_chat, &watcher_run)
                            .await
                            .ok()
                            .is_some_and(|snap| !snap["approval"].is_null())
                    } else {
                        false
                    };
                    let fixture_approval = if let Some(lab) = &watcher_lab {
                        lab.poll(&watcher_chat, &watcher_run)
                            .await
                            .ok()
                            .is_some_and(|snap| !snap["approval"].is_null())
                    } else {
                        false
                    };
                    watcher_waiting.store(
                        question_or_native_approval || generic_approval || fixture_approval,
                        Ordering::Release,
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            });
            let (written_tx, written_rx) = tokio::sync::oneshot::channel();
            let prompt_request = process.request_prompt(
                json!({"sessionId":sid,"prompt":prompt}),
                waiting,
                Some(written_tx),
            );
            tokio::pin!(prompt_request);
            let mut stop_guard = Some(stop_guard);
            let result = tokio::select! {
                result = &mut prompt_request => result,
                written = written_rx => {
                    // A whole frame went out: a Stop may now run (effects
                    // unknown). A failed or timed-out write keeps the lock:
                    // this task settles the run and its process first.
                    if written.unwrap_or(false) {
                        stop_guard.take();
                    }
                    prompt_request.await
                }
            };
            if result.is_ok() {
                stop_guard.take();
            }
            // Only the adapter's response to this exact request (correlated
            // by JSON-RPC id) confirms receipt. A local pipe write, a timeout
            // or a closed connection leaves dispatch `unknown`.
            if let Some(status) = dispatch_after_prompt(&result) {
                me.set_dispatch(&rid, status).await;
            }
            watcher.abort();
            let generic_result = if let Some(generic) = &generic_lab {
                generic.finish().await;
                generic.poll(&chat, &rid).await.ok()
            } else {
                None
            };
            let lab_result = if let Some(lab) = &lab {
                lab.finish_empty(&chat, &rid).await;
                lab.poll(&chat, &rid).await.ok()
            } else {
                None
            };
            if generic_lab.is_some() {
                me.generic_labs.lock().await.remove(&chat);
            }
            // Process cleanup and the record of its outcome are serialized
            // with Stop on the run's Stop lock, so a Stop either cleans the
            // process itself or reads this outcome; it never sees neither.
            // Declared first so the guard below is released before the map
            // entry for this run's Stop lock is cleaned up.
            let _lock_cleanup = CancelLockCleanup {
                locks: &me.cancel_locks,
                rid: &rid,
                lock: &run_lock,
            };
            #[cfg(test)]
            test_pause("task_before_cleanup", &rid).await;
            let _stop_guard = match stop_guard {
                Some(guard) => guard,
                None => run_lock.clone().lock_owned().await,
            };
            let cleanup = if generic_lab.is_some() {
                me.take_generic_process(&chat, &rid).await
            } else {
                None
            };
            let cleanup_failed = cleanup == Some(false);
            let may_discard_empty = generic_lab.is_some()
                && !rebind
                && !cleanup_failed
                && has_images
                && me.engine == "codex"
                && result
                    .as_ref()
                    .err()
                    .is_some_and(|e| codex_image_unsupported(e))
                && !generic_result
                    .as_ref()
                    .is_some_and(|snapshot| string(snapshot, "state") == "unknown");
            if may_discard_empty {
                me.generic_sessions.lock().await.remove(&chat);
            }
            let mut s = me.state.lock().await;
            s.question_calls
                .retain(|key| !key.starts_with(&format!("{rid}:")));
            s.question_used_calls
                .retain(|key| !key.starts_with(&format!("{rid}:")));
            let unanswered = s.questions.remove(&rid).is_some()
                || s.question_deliveries.values().any(|run| run == &rid);
            if let Some(r) = s.runs.get_mut(&rid) {
                if unanswered {
                    r["error"] = json!("OPENBOX_QUESTION_UNAVAILABLE");
                }
                if cleanup_failed {
                    r["error"] = json!("process cleanup unconfirmed");
                }
                if let Some(gone) = cleanup {
                    r["process_cleanup"] = json!(if gone { "confirmed" } else { "unconfirmed" });
                }
                if let Some(snapshot) = &generic_result {
                    r["approval_history"] = snapshot["approval_history"].clone();
                    r["tool_history"] = snapshot["tool_history"].clone();
                    if string(snapshot, "state") == "unknown" {
                        r["error"] = json!("tool outcome unknown");
                    }
                }
                if let Some(snapshot) = &lab_result {
                    r["approval_history"] = snapshot["approval_history"].clone();
                    r["receipt"] = snapshot["receipt"].clone();
                    if string(snapshot, "state") == "unknown" {
                        r["error"] = json!("tool outcome unknown");
                    }
                }
                if !matches!(string(r, "state"), "running" | "approval") {
                    return;
                }
                match result {
                    Ok(v)
                        if string(&v, "stopReason") == "end_turn"
                            && r["error"].is_null()
                            && (!me.official_chat
                                || me.engine != "codex"
                                || !string(r, "text").is_empty())
                            && (me.pupu_chat
                                || me.official_chat
                                    && (lab.is_some() || generic_lab.is_some())
                                || all_allowed_receipts_present(r)) =>
                    {
                        r["state"] = json!("completed")
                    }
                    Ok(v) => {
                        r["state"] = json!("unknown");
                        if r["error"].is_null() {
                            r["error"] = json!(if me.official_chat {
                                "OPENBOX_PROVIDER_ERROR".to_owned()
                            } else {
                                format!("unexpected stop reason: {}", string(&v, "stopReason"))
                            });
                        }
                    }
                    Err(e) => {
                        if me.engine == "codex"
                            && has_images
                            && !cleanup_failed
                            && r["error"].is_null()
                            && codex_image_unsupported(&e)
                        {
                            r["state"] = json!("failed");
                            r["error"] = json!("OPENBOX_IMAGE_UNSUPPORTED");
                            r["no_request_sent"] = json!(true);
                        } else {
                            r["state"] = json!("unknown");
                            r["error"] = json!(if me.official_chat
                                && e != super::offline_acp_process::AUTH_REQUIRED
                            {
                                "OPENBOX_PROVIDER_ERROR".to_owned()
                            } else {
                                e.to_string()
                            });
                        }
                    }
                }
                r["approval"] = Value::Null;
            }
            if let Some(r) = s.runs.get(&rid)
                && recoverable(r)
                && let Some(seq) = run_seq(r)
            {
                let digest = generation_digest(r);
                let generation = s
                    .generations
                    .get(&chat)
                    .and_then(|g| g["generation"].as_u64())
                    .unwrap_or(0)
                    + 1;
                s.generations.insert(
                    chat.clone(),
                    json!({"generation":generation,"run_id":rid,"seq":seq,"identity_digest":digest}),
                );
            }
            let discard_empty = generic_lab.is_some()
                && !rebind
                && s.runs
                    .get(&rid)
                    .is_some_and(|r| r["no_request_sent"] == true)
                && s.threads.get(&chat).is_some_and(|id| id == &sid);
            if discard_empty {
                s.threads.remove(&chat);
                s.generations.remove(&chat);
                s.thread_tools.remove(&chat);
                s.thread_models.remove(&chat);
                s.resumed.remove(&chat);
                s.options.remove(&chat);
            }
            let _ = me.commit(&s, "complete");
            drop(s);
            if me.official_chat {
                me.labs.lock().await.remove(&chat);
            }
        });
        Ok(out)
    }
    pub async fn media_capabilities(&self) -> Value {
        let process = self.process.read().await;
        let caps = &process.capabilities["agentCapabilities"]["promptCapabilities"];
        let enabled = self.official_chat || self.pupu_chat;
        let image = enabled && caps["image"].as_bool() == Some(true);
        let native_pdf =
            enabled && self.engine == "claude" && caps["embeddedContext"].as_bool() == Some(true);
        json!({"schema":"openbox.offline.media-capabilities.v1","image":image,"native_pdf":native_pdf,"model_image_guard":if self.engine == "codex" {"adapter"} else {"unknown"},"max_part_bytes":4194304,"max_total_bytes":8388608,"max_parts":16})
    }
    /// Cold recovery of completed generic tool sessions (BC-044) is admitted
    /// only in PuPu chat mode; every other mode refuses it before dispatch.
    pub fn cold_resume_supported(&self) -> bool {
        self.pupu_chat && self.cold_resume
    }
    pub fn supports_questions(&self) -> bool {
        self.official_chat || self.pupu_chat
    }
    pub async fn check_auth(&self) -> Result<Value, String> {
        if !self.official_chat {
            return Err("NotFound".into());
        }
        let process = self.process.read().await.clone();
        wait_for_official_auth(
            || process.request("auth/status", json!({})),
            std::time::Duration::from_secs(15),
            std::time::Duration::from_millis(500),
        )
        .await
        .map_err(str::to_owned)?;
        Ok(json!({"status":"authenticated"}))
    }
    async fn record_runtime_refusal(
        &self,
        chat: &str,
        rid: &str,
        intent: &str,
        code: &str,
        roles: Vec<String>,
    ) -> Result<(), String> {
        let mut s = self.state.lock().await;
        if s.runs.contains_key(rid) || s.runtime_refusals.contains_key(rid) {
            return Ok(());
        }
        s.runtime_refusals.insert(
            rid.to_owned(),
            json!({"chat_id":chat,"intent_sha256":intent,"code":code,"engine":self.engine,"mismatched_roles":roles,"checked_at_unix_ms":unix_ms()}),
        );
        match self.commit(&s, "refusal") {
            Ok(()) => Ok(()),
            // Not written: nothing durable, so nothing is published.
            Err(Commit::NotWritten(error)) => {
                s.runtime_refusals.remove(rid);
                Err(error)
            }
            // Written but not proven durable: a restart may read it, so this
            // run ID keeps the refusal here too and is never dispatched.
            Err(Commit::Uncertain(error)) => Err(error),
        }
    }
    async fn set_dispatch(&self, rid: &str, status: &str) {
        let mut s = self.state.lock().await;
        if let Some(run) = s.runs.get_mut(rid)
            && string(run, "dispatch") == "unknown"
        {
            run["dispatch"] = json!(status);
            run["dispatch_observed_at_unix_ms"] = json!(unix_ms());
            // Same rule as every journal write: not written rolls back;
            // replaced but not proven durable keeps the new value, which is
            // what the replaced state.json says (and the receipt did arrive).
            if let Err(Commit::NotWritten(_)) = self.commit(&s, "dispatch")
                && let Some(run) = s.runs.get_mut(rid)
            {
                run["dispatch"] = json!("unknown");
                if let Some(m) = run.as_object_mut() {
                    m.remove("dispatch_observed_at_unix_ms");
                }
            }
        }
    }
    /// Read-only runtime identity answer (plan H4, `openbox.offline.runtime.v1`).
    /// Never starts a process, sends a prompt or changes run state. IDs use the
    /// same v1 validation as start, poll and cancel.
    pub async fn runtime(&self, rid: &str, chat: &str) -> Result<Value, String> {
        if chat.is_empty() || chat.len() > 128 || !valid_id(rid) {
            return Err("invalid input".into());
        }
        let s = self.state.lock().await;
        Ok(runtime_answer(&s, rid, chat))
    }
    /// Identity persisted with a run at admission: the spawned process's
    /// verified runtime plus this Host's digest and instance capabilities, so
    /// a later Host answers with the original snapshot, never its own.
    fn runtime_snapshot(&self, runtime: &Value, effective: &Value) -> Value {
        if !runtime.is_object() {
            return Value::Null;
        }
        let mut snapshot = runtime.clone();
        // The configuration the adapter reported back for this run.
        snapshot["effective"] = effective.clone();
        snapshot["host"] =
            json!({"sha256":self.host_sha256,"contract":"openbox.offline.capabilities.v1"});
        // The same values the instance capability answers report.
        snapshot["capabilities"] = json!({"pupu_tools_multiturn":true,"pupu_tools_cancel":1,"pupu_tools_cold_resume":if self.cold_resume_supported() { 1 } else { 0 },"question":self.supports_questions()});
        snapshot
    }
    pub async fn poll(&self, rid: &str, chat: &str) -> Result<Value, String> {
        let mut out = self.poll_inner(rid, chat).await?;
        let state = self.state.lock().await;
        let run = state
            .runs
            .get(rid)
            .filter(|r| string(r, "chat_id") == chat)
            .ok_or("unknown run")?;
        out["question_history"] = run.get("question_history").cloned().unwrap_or(json!([]));
        out["question"] = state
            .questions
            .get(rid)
            .map(|q| q.question.clone())
            .unwrap_or(Value::Null);
        if !out["question"].is_null() {
            out["state"] = json!("question");
        }
        Ok(out)
    }
    pub async fn cancel(&self, chat: &str, rid: &str) -> Result<Value, String> {
        // Stop must not wait for a start that holds admission across native
        // RPCs (process spawn, session/load, configuration). Stops serialize
        // among themselves only. A start that has not reached the dispatch
        // fence is cancelled through its pending entry; a recorded run is
        // stopped through its owned process below.
        let response = cancel_response;
        // One synchronous decision against the start registry, taken while the
        // state lock is held so no fence can record the run in between.
        let decision = {
            let state = self.state.lock().await;
            // A run ID the journal binds to another chat (an adapter
            // ownership or a recorded refusal, with no run record) is refused
            // before the start registry is touched, so a foreign Stop cannot
            // claim it.
            if journal_binds_elsewhere(&state, rid, chat) {
                return Err("run identity conflict".into());
            }
            self.starts.stop(rid, chat, state.runs.contains_key(rid))
        };
        match decision {
            StopDecision::Result(result) => {
                return Ok(self.stop_owned_result(rid, chat, result).await);
            }
            StopDecision::Refused(error) => return Err(error.into()),
            StopDecision::Wait => {
                // Not under any Stop lock: waiting here must not delay other Stops.
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
                loop {
                    if let Some(result) = self.starts.result(rid, chat) {
                        return Ok(self.stop_owned_result(rid, chat, result).await);
                    }
                    if tokio::time::Instant::now() >= deadline {
                        // Fenced: nothing can be dispatched, but cleanup is not yet seen.
                        return Ok(response("unknown", "unconfirmed", "unchanged"));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
            StopDecision::UseRun => {}
        }
        let run_lock = self
            .cancel_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(rid.to_owned())
            .or_default()
            .clone();
        // The lock is held across the write-ahead and the first prompt frame,
        // whose write is itself bounded. Stop still has its own deadline: past
        // it, Stop goes on without the lock through the same steps below, so
        // the run's tools and approvals are fenced first, exactly one caller
        // takes the run's process out of its slot to clean it up, and the
        // result is recorded for a retried Stop to read back.
        let wait = super::offline_acp_process::WRITE_DEADLINE + std::time::Duration::from_secs(5);
        let _cancel = tokio::time::timeout(wait, run_lock.lock()).await.ok();
        // Drop this run's Stop lock from the map once no other Stop holds it.
        // Locals drop in reverse order, so `_cleanup` runs just before the
        // `_cancel` guard is released. That is safe: this Stop has no work left
        // then, and a Stop arriving in between creates a fresh lock for the run
        // and is serialized against later Stops through it.
        let _cleanup = CancelLockCleanup {
            locks: &self.cancel_locks,
            rid,
            lock: &run_lock,
        };
        // No broker operation takes the run-state lock while holding its own
        // lock. Clone the broker before taking state, then fence it while state
        // is held so approval and the durable stop have one ordering.
        let lab = { self.generic_labs.lock().await.get(chat).cloned() };
        let sid = {
            let mut state = self.state.lock().await;
            let run = state
                .runs
                .get(rid)
                .filter(|r| string(r, "chat_id") == chat)
                .ok_or("unknown run")?;
            if let Some(previous) = run.get("cancel_result") {
                return Ok(previous.clone());
            }
            if run.get("cancel_pending").is_some() {
                // Another Stop owns this run's cleanup: wait for its result
                // for a bounded time, or say it is not confirmed yet.
                drop(state);
                return Ok(self.await_cancel_result(rid).await);
            }
            if string(run, "tool_id") != "__generic__" {
                return Ok(response("unavailable", "not_applicable", "unchanged"));
            }
            if !matches!(string(run, "state"), "starting" | "running" | "approval") {
                // The run ended on its own; report its own process cleanup
                // only as far as it was recorded. A Builder run always had an
                // adapter: until its cleanup is recorded (for example the run
                // task has not reached it yet, its slot and ownership still
                // held), that cleanup is not confirmed.
                let cleanup = match string(run, "process_cleanup") {
                    "confirmed" => "confirmed",
                    _ => "unconfirmed",
                };
                return Ok(response("already_terminal", cleanup, "unknown"));
            }
            let sid = string(run, "thread_id").to_owned();
            let snapshot = if let Some(lab) = &lab {
                lab.finish().await;
                lab.poll(chat, rid).await.ok()
            } else {
                None
            };
            let run = state.runs.get_mut(rid).expect("checked");
            if let Some(snapshot) = snapshot {
                run["approval_history"] = snapshot["approval_history"].clone();
                run["tool_history"] = snapshot["tool_history"].clone();
            }
            run["state"] = json!("unknown");
            run["error"] = json!("OPENBOX_CANCELLED_EFFECTS_UNKNOWN");
            run["approval"] = Value::Null;
            state.pending.remove(rid);
            state.questions.remove(rid);
            // This Stop now owns the run's cleanup until it records a result.
            if let Some(run) = state.runs.get_mut(rid) {
                run["cancel_pending"] = json!(true);
            }
            // Even if this save fails, the Stop goes on: native cancel and
            // process cleanup still run for this run ID, and the result below
            // reports only what was actually confirmed. A retried Stop then
            // returns that same result instead of `already_terminal`.
            let _ = self.commit(&state, "stop");
            sid
        };
        let slot = {
            let mut processes = self.generic_processes.lock().await;
            if processes.get(chat).is_some_and(|(run, _, _)| run == rid) {
                processes.remove(chat)
            } else {
                None
            }
        };
        #[cfg(test)]
        test_pause("stop_cleanup_owned", rid).await;
        let cleanup = if let Some((_, process, task)) = slot {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                process.cancel_session(&sid),
            )
            .await;
            task.abort();
            let _ = task.await;
            if process.shutdown().await.is_ok() {
                self.release_exit(chat, rid).await;
                "confirmed"
            } else {
                "unconfirmed"
            }
        } else {
            "unconfirmed"
        };
        let result = response(
            if cleanup == "confirmed" {
                "cancelled"
            } else {
                "unknown"
            },
            cleanup,
            "unknown",
        );
        let mut state = self.state.lock().await;
        if let Some(run) = state.runs.get_mut(rid) {
            run["process_cleanup"] = json!(cleanup);
            run["cancel_result"] = result.clone();
            run.as_object_mut().map(|o| o.remove("cancel_pending"));
        }
        let _ = self.commit(&state, "stop_result");
        Ok(result)
    }
    /// Waits for the Stop that owns this run's cleanup to record its result.
    async fn await_cancel_result(&self, rid: &str) -> Value {
        for _ in 0..300 {
            if let Some(result) = self
                .state
                .lock()
                .await
                .runs
                .get(rid)
                .and_then(|r| r.get("cancel_result"))
            {
                return result.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        cancel_response("unknown", "unconfirmed", "unknown")
    }
    async fn poll_inner(&self, rid: &str, chat: &str) -> Result<Value, String> {
        let is_current = self
            .generic_processes
            .lock()
            .await
            .get(chat)
            .is_some_and(|(run, _, _)| run == rid);
        let generic = if is_current {
            self.generic_labs.lock().await.get(chat).cloned()
        } else {
            None
        };
        if let Some(generic) = generic {
            let snap = generic.poll(chat, rid).await?;
            let s = self.state.lock().await;
            let r = s
                .runs
                .get(rid)
                .filter(|r| string(r, "chat_id") == chat)
                .ok_or("unknown run")?;
            let mut out = json!({"state":r["state"],"text":r["text"],"approval":null,"approval_history":snap["approval_history"],"tool_history":snap["tool_history"],"effective_reasoning_effort":r.get("effective_reasoning_effort").cloned().unwrap_or(Value::Null),"no_request_sent":r.get("no_request_sent").cloned().unwrap_or(Value::Null),"error":r["error"],"receipt":null,"thread_id":r["thread_id"]});
            if matches!(string(r, "state"), "running" | "approval")
                && string(&snap, "state") == "approval"
            {
                out["state"] = json!("approval");
                out["approval"] = snap["approval"].clone();
            }
            if matches!(string(r, "state"), "running" | "approval")
                && string(&snap, "state") == "unknown"
            {
                out["state"] = json!("unknown");
            }
            return Ok(out);
        }
        let (mut result, use_lab) = {
            let s = self.state.lock().await;
            let r = s
                .runs
                .get(rid)
                .filter(|r| string(r, "chat_id") == chat)
                .ok_or("unknown run")?;
            (
                json!({"state":r["state"],"text":r["text"],"approval":r["approval"],"approval_history":r["approval_history"],"tool_history":r.get("tool_history").cloned().unwrap_or(json!([])),"effective_reasoning_effort":r.get("effective_reasoning_effort").cloned().unwrap_or(Value::Null),"no_request_sent":r.get("no_request_sent").cloned().unwrap_or(Value::Null),"error":r["error"],"receipt":r["receipt"],"thread_id":r["thread_id"]}),
                (self.pupu_chat || self.official_chat)
                    && string(r, "tool_id") == "sha256_bytes"
                    && matches!(string(r, "state"), "running" | "approval"),
            )
        };
        if use_lab
            && let Some(lab) = self.labs.lock().await.get(chat).cloned()
            && let Ok(snapshot) = lab.poll(chat, rid).await
        {
            if string(&snapshot, "state") == "approval" {
                result["state"] = json!("approval");
                result["approval"] = snapshot["approval"].clone();
            }
            result["approval_history"] = snapshot["approval_history"].clone();
            result["receipt"] = snapshot["receipt"].clone();
        }
        Ok(result)
    }
    pub async fn respond(
        &self,
        rid: &str,
        chat: &str,
        aid: &str,
        decision: &str,
    ) -> Result<Value, String> {
        if let Some(generic) = { self.generic_labs.lock().await.get(chat).cloned() } {
            return generic.respond(chat, rid, aid, decision).await;
        }
        if self.pupu_chat || self.official_chat {
            let valid = {
                let s = self.state.lock().await;
                s.runs.get(rid).is_some_and(|r| {
                    string(r, "chat_id") == chat
                        && string(r, "tool_id") == "sha256_bytes"
                        && string(r, "state") == "running"
                })
            };
            if !valid {
                return Err("stale approval".into());
            }
            let lab = self
                .labs
                .lock()
                .await
                .get(chat)
                .cloned()
                .ok_or("stale approval")?;
            return lab.respond(chat, rid, aid, decision).await;
        }
        let mut s = self.state.lock().await;
        let r = s
            .runs
            .get(rid)
            .filter(|r| string(r, "chat_id") == chat)
            .ok_or("unknown run")?;
        if string(r, "state") != "approval"
            || string(&r["approval"], "id") != aid
            || !matches!(decision, "allow" | "deny")
        {
            return Err(fail("stale approval"));
        }
        let (rpc, allow, deny) = s.pending.remove(rid).ok_or("stale approval")?;
        let r = s.runs.get_mut(rid).unwrap();
        let mut a = r["approval"].clone();
        a["decision"] = json!(decision);
        a["receipt"] = Value::Null;
        r["approval_history"].as_array_mut().unwrap().push(a);
        r["approval"] = Value::Null;
        r["state"] = json!("running");
        self.save(&s)?;
        drop(s);
        let process = self.process.read().await.clone();
        if let Err(error) = process.respond(rpc,json!({"outcome":{"outcome":"selected","optionId":if decision=="allow"{allow}else{deny}}})).await {
            let mut s = self.state.lock().await;
            if let Some(r) = s.runs.get_mut(rid) {
                r["state"] = json!("unknown");
                r["error"] = json!(format!("approval delivery uncertain: {error}"));
            }
            self.save(&s)?;
            return Err(error);
        }
        Ok(json!({"ok":true}))
    }
    async fn events(
        self: Arc<Self>,
        mut rx: tokio::sync::mpsc::Receiver<Inbound>,
        process: Arc<Process>,
        scope: Option<(String, String)>,
    ) {
        while let Some(event) = rx.recv().await {
            match event {
                Inbound::Barrier(done) => {
                    let _ = done.send(());
                }
                Inbound::Closed(reason) => {
                    let affected: Vec<_> = {
                        let s = self.state.lock().await;
                        s.runs
                            .iter()
                            .filter(|(id, r)| {
                                matches!(string(r, "state"), "running" | "approval" | "starting")
                                    && scope.as_ref().map_or(
                                        string(r, "tool_id") != "__generic__",
                                        |(chat, run)| string(r, "chat_id") == chat && *id == run,
                                    )
                            })
                            .map(|(id, r)| (string(r, "chat_id").to_owned(), id.clone()))
                            .collect()
                    };
                    for (chat, rid) in affected {
                        let generic = { self.generic_labs.lock().await.get(&chat).cloned() };
                        let generic_snapshot = if let Some(generic) = generic {
                            generic.finish().await;
                            generic.poll(&chat, &rid).await.ok()
                        } else {
                            None
                        };
                        let lab = { self.labs.lock().await.get(&chat).cloned() };
                        let snapshot = if let Some(lab) = &lab {
                            lab.finish_empty(&chat, &rid).await;
                            lab.poll(&chat, &rid).await.ok()
                        } else {
                            None
                        };
                        let mut s = self.state.lock().await;
                        if let Some(r) = s.runs.get_mut(&rid)
                            && matches!(string(r, "state"), "running" | "approval" | "starting")
                        {
                            if let Some(snapshot) = generic_snapshot {
                                r["approval_history"] = snapshot["approval_history"].clone();
                                r["tool_history"] = snapshot["tool_history"].clone();
                            }
                            if let Some(snapshot) = snapshot {
                                r["approval_history"] = snapshot["approval_history"].clone();
                                r["receipt"] = snapshot["receipt"].clone();
                            }
                            r["state"] = json!("unknown");
                            r["error"] = json!(if self.official_chat {
                                "OPENBOX_PROVIDER_ERROR".to_owned()
                            } else {
                                format!("ACP disconnected: {reason}")
                            });
                            r["approval"] = Value::Null;
                        }
                        s.pending.remove(&rid);
                        s.questions.remove(&rid);
                        let _ = self.save(&s);
                        drop(s);
                        if self.official_chat {
                            self.labs.lock().await.remove(&chat);
                        }
                        self.generic_labs.lock().await.remove(&chat);
                    }
                }
                Inbound::Notification { method, params } => {
                    if method == "$/cancel_request" {
                        let mut state = self.state.lock().await;
                        let id = params.get("requestId");
                        let affected = state
                            .questions
                            .iter()
                            .find(|(_, q)| {
                                Some(&q.rpc_id) == id && Arc::ptr_eq(&q.process, &process)
                            })
                            .map(|(rid, _)| rid.clone());
                        if let Some(rid) = affected {
                            state.questions.remove(&rid);
                            if let Some(run) = state.runs.get_mut(&rid) {
                                run["error"] = json!("OPENBOX_QUESTION_EXPIRED");
                            }
                            let _ = self.save(&state);
                        }
                        continue;
                    }
                    if method != "session/update" {
                        continue;
                    }
                    let sid = string(&params, "sessionId");
                    let u = &params["update"];
                    let mut s = self.state.lock().await;
                    let rid =
                        s.runs
                            .iter()
                            .find(|(id, r)| {
                                string(r, "thread_id") == sid
                                    && scope.as_ref().map_or(
                                        string(r, "tool_id") != "__generic__",
                                        |(chat, run)| string(r, "chat_id") == chat && *id == run,
                                    )
                                    && matches!(string(r, "state"), "running" | "approval")
                            })
                            .map(|(id, _)| id.clone());
                    let Some(rid) = rid else {
                        drop(s);
                        if let Some((chat, _)) = &scope {
                            let kind = string(u, "sessionUpdate").to_owned();
                            let mut replay = self.load_replay.lock().await;
                            let counts = replay.entry(chat.clone()).or_insert_with(|| json!({}));
                            if counts
                                .as_object()
                                .is_some_and(|m| m.len() < 64 || m.contains_key(&kind))
                            {
                                counts[&kind] = json!(counts[&kind].as_u64().unwrap_or(0) + 1);
                            }
                        }
                        continue;
                    };
                    let generic = s
                        .runs
                        .get(&rid)
                        .is_some_and(|r| string(r, "tool_id") == "__generic__");
                    if generic
                        && s.runs
                            .get(&rid)
                            .is_some_and(|r| generic_initial(&self.engine, u, r))
                    {
                        s.proposals.insert(
                            format!("{}:{}", rid, string(u, "toolCallId")),
                            json!({"title":u["title"],"name":u["name"],"arguments":u["rawInput"]}),
                        );
                    }
                    if self.engine == "codex" && string(u, "sessionUpdate") == "tool_call" {
                        let raw = &u["rawInput"];
                        let args = &raw["arguments"];
                        if (((self.pupu_chat || self.official_chat)
                            && string(raw, "server") == "pupu_callable"
                            && valid_pupu_args(args))
                            || (!(self.pupu_chat || self.official_chat)
                                && string(raw, "server") == "openbox_offline"
                                && valid_arguments("codex", args)))
                            && string(raw, "tool") == "sha256_bytes"
                            && !string(u, "toolCallId").is_empty()
                        {
                            s.proposals.insert(
                                format!("{}:{}", rid, string(u, "toolCallId")),
                                json!({"title":u["title"],"arguments":args}),
                            );
                        }
                    }
                    if self.official_chat
                        && self.engine == "claude"
                        && recognized_official_tool_initial(&self.engine, u)
                    {
                        s.proposals.insert(
                            format!("{}:{}", rid, string(u, "toolCallId")),
                            json!({"title":u["title"]}),
                        );
                    }
                    let call = string(u, "toolCallId");
                    let call_key = format!("{}:{}", rid, call);
                    let is_question_initial = self.engine == "claude"
                        && string(u, "sessionUpdate") == "tool_call"
                        && !call.is_empty()
                        && string(u, "name") == "AskUserQuestion"
                        && u.pointer("/_meta/claudeCode/toolName")
                            .and_then(Value::as_str)
                            == Some("AskUserQuestion");
                    if is_question_initial {
                        s.question_calls.insert(call_key.clone());
                    }
                    let question_update = s.question_calls.contains(&call_key)
                        && string(u, "sessionUpdate") == "tool_call_update";
                    let recognized = if generic {
                        let r = s.runs.get(&rid).expect("run");
                        if string(u, "sessionUpdate") == "tool_call" {
                            generic_initial(&self.engine, u, r)
                        } else {
                            generic_update(
                                &self.engine,
                                u,
                                r,
                                s.proposals
                                    .get(&format!("{}:{}", rid, string(u, "toolCallId"))),
                            )
                        }
                    } else if string(u, "sessionUpdate") == "tool_call" {
                        recognized_official_tool_initial(&self.engine, u)
                    } else {
                        recognized_official_tool_update(
                            &self.engine,
                            u,
                            s.proposals.contains_key(&format!(
                                "{}:{}",
                                rid,
                                string(u, "toolCallId")
                            )),
                        )
                    };
                    let r = s.runs.get_mut(&rid).unwrap();
                    if self.official_chat
                        && matches!(string(u, "sessionUpdate"), "tool_call" | "tool_call_update")
                        && !(is_question_initial || question_update)
                        && (!matches!(string(r, "tool_id"), "sha256_bytes" | "__generic__")
                            || !recognized)
                    {
                        r["error"] = json!("OPENBOX_UNEXPECTED_TOOL");
                    }
                    if string(u, "sessionUpdate") == "agent_message_chunk"
                        && string(&u["content"], "type") == "text"
                        && (!self.official_chat
                            || self.engine != "codex"
                            || official_codex_text_is_model(u))
                    {
                        let old = string(r, "text").to_owned();
                        r["text"] = json!(format!("{}{}", old, string(&u["content"], "text")));
                    }
                    if !generic
                        && string(u, "sessionUpdate") == "tool_call_update"
                        && !u["rawOutput"].is_null()
                    {
                        let call = string(u, "toolCallId");
                        let hist = r["approval_history"].as_array_mut().unwrap();
                        let matches: Vec<_> = hist
                            .iter()
                            .enumerate()
                            .filter(|(_, a)| {
                                string(a, "tool_call_id") == call
                                    && string(a, "decision") == "allow"
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if matches.len() == 1 {
                            let i = matches[0];
                            let mut receipt = if let Some(raw) = u["rawOutput"].as_str() {
                                serde_json::from_str::<Value>(raw).unwrap_or(Value::Null)
                            } else {
                                u["rawOutput"].clone()
                            };
                            if self.engine == "codex" {
                                receipt = receipt
                                    .pointer("/result/structuredContent")
                                    .cloned()
                                    .unwrap_or(Value::Null);
                            }
                            if valid_receipt(&receipt, &hist[i]["arguments"]) {
                                hist[i]["receipt"] = receipt.clone();
                                r["receipt"] = receipt;
                            } else {
                                r["error"] = json!("invalid tool receipt");
                            }
                        }
                    }
                    let _ = self.save(&s);
                }
                Inbound::Request { id, method, params } => {
                    let mut s = self.state.lock().await;
                    let sid = string(&params, "sessionId");
                    let rid =
                        s.runs
                            .iter()
                            .find(|(id, r)| {
                                string(r, "thread_id") == sid
                                    && scope.as_ref().map_or(
                                        string(r, "tool_id") != "__generic__",
                                        |(chat, run)| string(r, "chat_id") == chat && *id == run,
                                    )
                                    && string(r, "state") == "running"
                            })
                            .map(|(id, _)| id.clone());
                    let mut accepted = false;
                    let mut native_allow: Option<String> = None;
                    let mut question_reject = false;
                    if method == "elicitation/create" {
                        let call = string(&params, "toolCallId");
                        let origin = rid.as_ref().is_some_and(|rid| {
                            let key = format!("{}:{}", rid, call);
                            if self.engine == "claude" {
                                s.question_calls.contains(&key) && !s.proposals.contains_key(&key)
                            } else {
                                let meta = &params["_meta"]["codex"];
                                !call.is_empty()
                                    && meta.as_object().is_some_and(|m| {
                                        m.len() == 1 && m.contains_key("autoResolutionMs")
                                    })
                                    && (meta["autoResolutionMs"].is_null()
                                        || meta["autoResolutionMs"].as_u64().is_some())
                                    && !s.proposals.contains_key(&key)
                            }
                        });
                        if origin
                            && let Some(rid) = rid.as_ref()
                            && !s.questions.contains_key(rid)
                            && !s.question_used_calls.contains(&format!("{}:{}", rid, call))
                            && s.runs.get(rid).is_some_and(|r| {
                                r["question_history"].as_array().is_some_and(|h| {
                                    h.len() < 128
                                        && h.iter().map(|v| v.to_string().len()).sum::<usize>()
                                            < 1048576
                                })
                            })
                        {
                            let mut a = [0u8; 16];
                            let mut b = [0u8; 16];
                            if getrandom::fill(&mut a).is_ok() && getrandom::fill(&mut b).is_ok() {
                                let qid = a.iter().map(|x| format!("{x:02x}")).collect::<String>();
                                let revision =
                                    b.iter().map(|x| format!("{x:02x}")).collect::<String>();
                                if let Ok(question) = crate::question::parse_question(
                                    &self.engine,
                                    &params,
                                    &qid,
                                    &revision,
                                ) {
                                    s.question_used_calls.insert(format!("{}:{}", rid, call));
                                    s.questions.insert(
                                        rid.clone(),
                                        PendingQuestion {
                                            rpc_id: id.clone(),
                                            process: process.clone(),
                                            question,
                                        },
                                    );
                                    accepted = true;
                                }
                            }
                        }
                        if !accepted {
                            question_reject = true;
                            if let Some(rid) = rid.as_ref()
                                && let Some(r) = s.runs.get_mut(rid)
                            {
                                r["error"] = json!("OPENBOX_QUESTION_UNAVAILABLE");
                            }
                        }
                    }

                    if (self.pupu_chat || self.official_chat)
                        && method == "session/request_permission"
                        && let Some(rid) = &rid
                    {
                        let opts = params["options"].as_array().cloned().unwrap_or_default();
                        let choices: Vec<_> = opts
                            .iter()
                            .filter(|o| {
                                string(o, "kind") == "allow_once"
                                    && !string(o, "optionId").is_empty()
                            })
                            .collect();
                        let tool = &params["toolCall"];
                        let call = string(tool, "toolCallId");
                        let selected_run = s.runs.get(rid);
                        let is_generic =
                            selected_run.is_some_and(|r| string(r, "tool_id") == "__generic__");
                        let selected = selected_run.is_some_and(|r| {
                            matches!(string(r, "tool_id"), "sha256_bytes" | "__generic__")
                        });
                        let valid = if is_generic && self.engine == "claude" {
                            generic_claude_permission(
                                selected_run.expect("generic run"),
                                tool,
                                s.proposals.get(&format!("{}:{}", rid, call)),
                            )
                        } else if self.engine == "codex" {
                            s.proposals.contains_key(&format!("{}:{}", rid, call))
                        } else {
                            string(tool, "title") == "pupu_callable: sha256_bytes"
                                && valid_pupu_args(&tool["rawInput"])
                        };
                        if selected && !call.is_empty() && choices.len() == 1 && valid {
                            native_allow = Some(string(choices[0], "optionId").to_owned());
                        }
                    }
                    if !self.official_chat
                        && !self.pupu_chat
                        && method == "session/request_permission"
                        && let Some(rid) = rid
                    {
                        let opts = params["options"].as_array().cloned().unwrap_or_default();
                        let allow: Vec<_> = opts
                            .iter()
                            .filter(|o| string(o, "kind") == "allow_once")
                            .collect();
                        let deny: Vec<_> = opts
                            .iter()
                            .filter(|o| string(o, "kind") == "reject_once")
                            .collect();
                        let tool = &params["toolCall"];
                        let call = string(tool, "toolCallId");
                        let proposal = s.proposals.get(&format!("{}:{}", rid, call)).cloned();
                        if allow.len() == 1
                            && deny.len() == 1
                            && !call.is_empty()
                            && !string(allow[0], "optionId").is_empty()
                            && !string(deny[0], "optionId").is_empty()
                            && if self.engine == "codex" {
                                proposal.is_some()
                            } else {
                                string(tool, "title") == "openbox_offline: sha256_bytes"
                                    && valid_arguments("claude", &tool["rawInput"])
                            }
                        {
                            let mut bytes = [0u8; 16];
                            if getrandom::fill(&mut bytes).is_ok() {
                                let aid =
                                    bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
                                let (title, args) = if let Some(p) = proposal {
                                    (p["title"].clone(), p["arguments"].clone())
                                } else {
                                    (tool["title"].clone(), tool["rawInput"].clone())
                                };
                                let r = s.runs.get_mut(&rid).unwrap();
                                r["approval"] = json!({"id":aid,"tool":title,"arguments":args,"tool_call_id":call});
                                r["state"] = json!("approval");
                                s.pending.insert(
                                    rid,
                                    (
                                        id.clone(),
                                        string(allow[0], "optionId").to_owned(),
                                        string(deny[0], "optionId").to_owned(),
                                    ),
                                );
                                accepted = self.save(&s).is_ok();
                            }
                        }
                    }
                    drop(s);
                    if question_reject {
                        let _ = process.respond(id, json!({"action":"cancel"})).await;
                    } else if let Some(option) = native_allow {
                        let _ = process
                            .respond(
                                id,
                                json!({"outcome":{"outcome":"selected","optionId":option}}),
                            )
                            .await;
                    } else if !accepted {
                        let _ = process
                            .respond(id, json!({"outcome":{"outcome":"cancelled"}}))
                            .await;
                    }
                }
            }
        }
    }
    pub async fn question_respond(
        &self,
        chat: &str,
        rid: &str,
        qid: &str,
        revision: &str,
        action: &str,
        answers: Value,
    ) -> Result<Value, String> {
        let mut state = self.state.lock().await;
        let run = state
            .runs
            .get(rid)
            .filter(|r| string(r, "chat_id") == chat)
            .ok_or("unknown run")?;
        if let Some(prior) = run["question_history"]
            .as_array()
            .and_then(|history| history.iter().find(|h| h["question"]["id"] == qid))
        {
            if string(run, "state") == "unknown" || state.question_deliveries.contains_key(qid) {
                return Err("question outcome unknown".into());
            }
            if prior["question"]["revision"] == revision
                && prior["response"] == json!({"action":action,"answers":answers})
            {
                return Ok(json!({"ok":true,"replayed":true}));
            }
            return Err("stale question".into());
        }
        if string(run, "state") != "running" {
            return Err("stale question".into());
        }
        let pending = state
            .questions
            .get(rid)
            .filter(|p| p.question["id"] == qid && p.question["revision"] == revision)
            .ok_or("stale question")?;
        crate::question::validate_answer(&pending.question, action, &answers)?;
        let pending = state.questions.remove(rid).expect("checked");
        state
            .question_deliveries
            .insert(qid.to_owned(), rid.to_owned());
        drop(state);
        let response = if action == "accept" {
            json!({"action":action,"content":answers})
        } else {
            json!({"action":action})
        };
        if pending
            .process
            .respond(pending.rpc_id, response)
            .await
            .is_err()
        {
            let mut state = self.state.lock().await;
            if let Some(run) = state.runs.get_mut(rid) {
                run["state"] = json!("unknown");
                run["error"] = json!("question response delivery unknown");
            }
            self.save(&state)?;
            return Err("question outcome unknown".into());
        }
        let mut state = self.state.lock().await;
        let run = state.runs.get_mut(rid).ok_or("unknown run")?;
        if !run["question_history"].is_array() {
            run["question_history"] = json!([]);
        }
        run["question_history"].as_array_mut().expect("array").push(
            json!({"question":pending.question,"response":{"action":action,"answers":answers}}),
        );
        state.question_deliveries.remove(qid);
        if self.save(&state).is_err() {
            if let Some(run) = state.runs.get_mut(rid) {
                run["state"] = json!("unknown");
                run["error"] = json!("question journal unavailable");
            }
            return Err("question outcome unknown".into());
        }
        if state
            .runs
            .get(rid)
            .is_some_and(|run| string(run, "state") == "unknown")
        {
            return Err("question outcome unknown".into());
        }
        Ok(json!({"ok":true,"replayed":false}))
    }
    pub async fn generic_claim(&self, chat: &str, rid: &str) -> Result<Value, String> {
        let lab = self
            .generic_labs
            .lock()
            .await
            .get(chat)
            .cloned()
            .ok_or("unknown run")?;
        lab.claim(chat, rid).await
    }
    pub async fn generic_update(
        &self,
        chat: &str,
        rid: &str,
        claim: &str,
        kind: &str,
        data: Value,
    ) -> Result<Value, String> {
        let lab = self
            .generic_labs
            .lock()
            .await
            .get(chat)
            .cloned()
            .ok_or("unknown run")?;
        lab.update(chat, rid, claim, kind, data).await
    }
    pub async fn generic_decision(
        &self,
        chat: &str,
        rid: &str,
        claim: &str,
        interaction: &str,
    ) -> Result<Value, String> {
        let lab = self
            .generic_labs
            .lock()
            .await
            .get(chat)
            .cloned()
            .ok_or("unknown run")?;
        lab.decision(chat, rid, claim, interaction).await
    }
    pub async fn shutdown(&self) -> Result<(), String> {
        let keys: Vec<_> = self
            .generic_processes
            .lock()
            .await
            .iter()
            .map(|(chat, (rid, _, _))| (chat.clone(), rid.clone()))
            .collect();
        for (chat, rid) in keys {
            match self.cleanup_generic_process(&chat, &rid).await {
                Err(error) if error != CLEANUP_ELSEWHERE => return Err(error),
                _ => {}
            }
        }
        let process = self.process.read().await.clone();
        process.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_bundle_v2_validates_canonical_digest_and_manifest() {
        use sha2::{Digest, Sha256};
        let body = "Skill 中文 body";
        let mut value = json!({"schema":"openbox.skill.bundle.v2","identity":{"source":"project-agents","source_id":"/tmp/skill/SKILL.md","name":"示例"},"inventory_revision":format!("sha256:{}","1".repeat(64)),"skill_revision":format!("sha256:{}","2".repeat(64)),"body_sha256":format!("{:x}",Sha256::digest(body.as_bytes())),"body":body,"resources":[{"path":"SKILL.md","size":7,"sha256":"a".repeat(64)},{"path":"scripts/run.py","size":6,"sha256":"b".repeat(64)}],"scripts":[{"id":"scripts/run.py","sha256":"b".repeat(64),"interpreter":"packaged-python-stdlib-subset","max_arguments":32,"max_argument_bytes":4096,"timeout_seconds":30}]});
        let core = json!({"identity":value["identity"],"inventory_revision":value["inventory_revision"],"skill_revision":value["skill_revision"],"body_sha256":value["body_sha256"],"resources":value["resources"],"scripts":value["scripts"]});
        value["bundle_digest"] = json!(format!(
            "sha256:{:x}",
            Sha256::digest(serde_json::to_vec(&core).unwrap())
        ));
        let parsed: SkillSnapshot = serde_json::from_value(value.clone()).unwrap();
        assert!(parsed.valid());
        assert!(parsed.projection().contains("scripts/run.py"));
        value["resources"][1]["sha256"] = json!("c".repeat(64));
        assert!(
            !serde_json::from_value::<SkillSnapshot>(value)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn skill_snapshot_is_closed_bounded_and_digest_bound() {
        use sha2::{Digest, Sha256};
        let body = "PUPU_QA_READONLY_SKILL_v1";
        let snapshot = json!({"identity":{"source":"skillpack","source_id":"skillpack.qa","name":"QA"},"inventory_revision":format!("sha256:{}","1".repeat(64)),"skill_revision":format!("sha256:{}","2".repeat(64)),"body_sha256":format!("{:x}",Sha256::digest(body.as_bytes())),"body":body});
        let parsed: SkillSnapshot = serde_json::from_value(snapshot.clone()).unwrap();
        assert!(parsed.valid());
        assert!(!parsed.metadata().to_string().contains(body));
        assert_eq!(
            parsed.projection(),
            format!(
                "Read-only skill snapshot\nName: QA\nSource: skillpack/skillpack.qa\nRevision: sha256:{}\n\n{}",
                "2".repeat(64),
                body
            )
        );
        let mut changed = snapshot.clone();
        changed["body"] = json!("tampered");
        assert!(
            !serde_json::from_value::<SkillSnapshot>(changed)
                .unwrap()
                .valid()
        );
        let mut bad_id = snapshot.clone();
        bad_id["identity"]["name"] = json!("bad\nname");
        assert!(
            !serde_json::from_value::<SkillSnapshot>(bad_id)
                .unwrap()
                .valid()
        );
        let mut extra = snapshot.clone();
        extra["extra"] = json!(true);
        assert!(serde_json::from_value::<SkillSnapshot>(extra).is_err());
        let mut large = snapshot;
        large["body"] = json!("a".repeat(65537));
        assert!(
            !serde_json::from_value::<SkillSnapshot>(large)
                .unwrap()
                .valid()
        );
    }
    #[test]
    fn official_tool_projection_requires_known_selected_call() {
        let codex = json!({"sessionUpdate":"tool_call","toolCallId":"c1","rawInput":{"server":"pupu_callable","tool":"sha256_bytes","arguments":{"input_base64":"YWJj"}}});
        assert!(recognized_official_tool_initial("codex", &codex));
        let mut wrong = codex.clone();
        wrong["rawInput"]["tool"] = json!("shell");
        assert!(!recognized_official_tool_initial("codex", &wrong));
        let update =
            json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed"});
        assert!(recognized_official_tool_update("codex", &update, true));
        assert!(!recognized_official_tool_update("codex", &update, false));
        let claude = json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"pupu_callable: sha256_bytes","name":"mcp__pupu_callable__sha256_bytes","rawInput":{},"_meta":{"claudeCode":{"toolName":"mcp__pupu_callable__sha256_bytes"}}});
        assert!(recognized_official_tool_initial("claude", &claude));
        let mut input = json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","rawInput":{"input_base64":"YWJj"},"_meta":{"claudeCode":{"toolName":"mcp__pupu_callable__sha256_bytes"}}});
        assert!(recognized_official_tool_update("claude", &input, true));
        input["rawInput"]["extra"] = json!(true);
        assert!(!recognized_official_tool_update("claude", &input, true));
        input["_meta"]["claudeCode"]["toolName"] = json!("other");
        assert!(!recognized_official_tool_update("claude", &input, true));
    }
    #[test]
    fn official_capability_admission_replay_and_session_binding() {
        let rid = "1".repeat(32);
        assert!(
            validate_start(
                true,
                false,
                false,
                "chat",
                "hello",
                &rid,
                None,
                Some("sha256_bytes"),
                None
            )
            .is_err()
        );
        assert!(
            validate_start(
                true,
                false,
                true,
                "chat",
                "hello",
                &rid,
                None,
                Some("other"),
                None
            )
            .is_err()
        );
        assert!(
            validate_start(
                true,
                false,
                true,
                "chat",
                "hello",
                &rid,
                None,
                Some("sha256_bytes"),
                None
            )
            .is_ok()
        );
        let mut s = State {
            threads: HashMap::new(),
            thread_tools: HashMap::new(),
            thread_models: HashMap::new(),
            runs: HashMap::new(),
            resumed: HashSet::new(),
            pending: HashMap::new(),
            proposals: HashMap::new(),
            questions: HashMap::new(),
            question_calls: HashSet::new(),
            question_used_calls: HashSet::new(),
            question_deliveries: HashMap::new(),
            options: HashMap::new(),
            generations: HashMap::new(),
            runtime_refusals: HashMap::new(),
            unconfirmed_exits: HashMap::new(),
            next_seq: 0,
        };
        s.threads.insert("chat".into(), "session".into());
        s.thread_tools.insert("chat".into(), true);
        s.runs.insert(rid.clone(), json!({"chat_id":"chat","input_text":"hello","model_id":null,"tool_id":"sha256_bytes","skill":null,"thread_id":"session","state":"completed"}));
        assert!(
            admit_start(
                &s,
                true,
                false,
                "chat",
                "hello",
                &rid,
                None,
                Some("sha256_bytes"),
                &Value::Null
            )
            .unwrap()
            .is_some()
        );
        assert!(
            admit_start(
                &s,
                true,
                false,
                "chat",
                "different",
                &rid,
                None,
                Some("sha256_bytes"),
                &Value::Null
            )
            .is_err()
        );
        assert_eq!(
            admit_start(
                &s,
                true,
                false,
                "chat",
                "next",
                &"2".repeat(32),
                None,
                Some("sha256_bytes"),
                &Value::Null
            )
            .unwrap_err(),
            "OPENBOX_TOOL_SELECTION_UNAVAILABLE"
        );
        assert_eq!(
            admit_start(
                &s,
                true,
                false,
                "chat",
                "next",
                &"2".repeat(32),
                None,
                None,
                &Value::Null
            )
            .unwrap_err(),
            "OPENBOX_TOOL_SELECTION_UNAVAILABLE"
        );
        s.threads.insert("text".into(), "session2".into());
        assert!(
            admit_start(
                &s,
                true,
                false,
                "text",
                "next",
                &"3".repeat(32),
                None,
                None,
                &Value::Null
            )
            .unwrap()
            .is_none()
        );
    }
    #[test]
    fn official_auth_distinguishes_pending_from_signed_out() {
        assert_eq!(official_auth_result(&json!({"state":"unknown"})), None);
        assert_eq!(official_auth_result(&json!({})), None);
        assert_eq!(
            official_auth_result(&json!({"state":"unauthenticated"})),
            Some(Err("OPENBOX_AUTH_REQUIRED"))
        );
        assert_eq!(
            official_auth_result(&json!({"state":"authenticated"})),
            Some(Ok(()))
        );
    }
    #[tokio::test]
    async fn auth_wait_requires_current_child_confirmation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = AtomicUsize::new(0);
        let value = wait_for_official_auth(
            || async {
                let i = count.fetch_add(1, Ordering::Relaxed);
                Ok(json!({"state":if i < 2 {"unknown"} else {"authenticated"}}))
            },
            std::time::Duration::from_millis(100),
            std::time::Duration::from_millis(1),
        )
        .await;
        assert_eq!(value, Ok(()));
        let unknown = wait_for_official_auth(
            || async { Ok(json!({"state":"unknown"})) },
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(1),
        )
        .await;
        assert_eq!(unknown, Err("OPENBOX_AUTH_STATUS_UNAVAILABLE"));
        let signed_out = wait_for_official_auth(
            || async { Ok(json!({"state":"unauthenticated"})) },
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(1),
        )
        .await;
        assert_eq!(signed_out, Err("OPENBOX_AUTH_REQUIRED"));
    }
    #[test]
    fn generic_admission_is_restricted_to_fixture_or_enabled_official() {
        let rid = "1".repeat(32);
        assert!(
            validate_start(
                false,
                true,
                false,
                "chat",
                "text",
                &rid,
                None,
                Some("__generic__"),
                None
            )
            .is_ok()
        );
        assert!(
            validate_start(
                true,
                false,
                true,
                "chat",
                "text",
                &rid,
                None,
                Some("__generic__"),
                None
            )
            .is_ok()
        );
        assert!(
            validate_start(
                true,
                false,
                false,
                "chat",
                "text",
                &rid,
                None,
                Some("__generic__"),
                None
            )
            .is_err()
        );
        assert!(
            validate_start(
                false,
                false,
                false,
                "chat",
                "text",
                &rid,
                None,
                Some("__generic__"),
                None
            )
            .is_err()
        );
    }
    #[test]
    fn generic_tool_events_are_bound_to_declared_names_and_call_ids() {
        let run = json!({"tool_binding":{"tools":[{"name":"search"}]}});
        let codex = json!({"sessionUpdate":"tool_call","toolCallId":"c1","rawInput":{"server":"pupu_tools","tool":"search","arguments":{"q":"x"}}});
        assert!(generic_initial("codex", &codex, &run));
        let mut wrong = codex.clone();
        wrong["rawInput"]["tool"] = json!("other");
        assert!(!generic_initial("codex", &wrong, &run));
        let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"c1"});
        assert!(!generic_update("codex", &update, &run, None));
        assert!(generic_update("codex", &update, &run, Some(&codex)));
        let claude = json!({"sessionUpdate":"tool_call","toolCallId":"c2","title":"pupu_tools: search","name":"mcp__pupu_tools__search","rawInput":{},"_meta":{"claudeCode":{"toolName":"mcp__pupu_tools__search"}}});
        assert!(generic_initial("claude", &claude, &run));
        let run_two = json!({"tool_binding":{"tools":[{"name":"search"},{"name":"other"}]}});
        let proposal = json!({"name":"mcp__pupu_tools__search"});
        let correct = json!({"sessionUpdate":"tool_call_update","toolCallId":"c2","_meta":{"claudeCode":{"toolName":"mcp__pupu_tools__search"}}});
        assert!(generic_update(
            "claude",
            &correct,
            &run_two,
            Some(&proposal)
        ));
        let mut other = correct.clone();
        other["_meta"]["claudeCode"]["toolName"] = json!("mcp__pupu_tools__other");
        assert!(!generic_update("claude", &other, &run_two, Some(&proposal)));
        assert!(generic_claude_permission(
            &run_two,
            &json!({"title":"pupu_tools: search","rawInput":{}}),
            Some(&proposal)
        ));
        assert!(!generic_claude_permission(
            &run_two,
            &json!({"title":"pupu_tools: other","rawInput":{}}),
            Some(&proposal)
        ));
        let mut wrong = claude;
        wrong["_meta"]["claudeCode"]["toolName"] = json!("mcp__pupu_tools__other");
        assert!(!generic_initial("claude", &wrong, &run));
    }
    #[test]
    fn codex_text_requires_structured_model_origin() {
        assert!(official_codex_text_is_model(
            &json!({"messageId":"item-1","content":{"text":"Warning: user text"}})
        ));
        assert!(!official_codex_text_is_model(
            &json!({"content":{"text":"Warning: /private/secret"}})
        ));
        assert!(!official_codex_text_is_model(&json!({"messageId":""})));
    }
    #[test]
    fn official_model_must_be_advertised_and_is_part_of_intent() {
        let options = json!({"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"a","options":[{"value":"a"},{"value":"b"}]}]});
        assert_eq!(model_config_id(&options, "b"), Some("model"));
        assert_eq!(model_config_id(&options, "c"), None);
        let mut ambiguous = options.clone();
        ambiguous["configOptions"]
            .as_array_mut()
            .unwrap()
            .push(options["configOptions"][0].clone());
        assert_eq!(model_config_id(&ambiguous, "a"), None);
        let run = json!({"chat_id":"chat","input_text":"hello","model_id":"a"});
        assert!(same_intent(&run, "chat", "hello", Some("a")));
        assert!(!same_intent(&run, "chat", "hello", Some("b")));
        assert!(!same_intent(&run, "chat", "hello", None));
    }
    #[test]
    fn fixture_arguments_and_receipts_are_bound_to_exact_operation() {
        let args = json!({"request_id":"0123456789abcdef", "fixture_digest":FIXTURE_DIGEST, "input_base64":"YWJj"});
        assert!(valid_arguments("claude", &args));
        assert!(!valid_arguments("codex", &args));
        let mut receipt = json!({"request_id":"0123456789abcdef", "status":"completed", "scope":"passive_callable_fixture_only", "fixture":"sha256_bytes", "fixture_revision":1, "fixture_digest":FIXTURE_DIGEST, "input_bytes":3, "algorithm":"sha256", "digest":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"});
        assert!(valid_receipt(&receipt, &args));
        assert!(!all_allowed_receipts_present(
            &json!({"approval_history":[{"decision":"allow","arguments":args,"receipt":null}]})
        ));
        assert!(all_allowed_receipts_present(
            &json!({"approval_history":[{"decision":"deny","arguments":args,"receipt":null}]})
        ));
        receipt["digest"] = json!("wrong");
        assert!(!valid_receipt(&receipt, &args));
        let mut extra = args.clone();
        extra["extra"] = json!(true);
        assert!(!valid_arguments("claude", &extra));
    }
}

#[cfg(test)]
mod cold_recovery_tests {
    use super::*;
    use crate::generic_broker::ToolBinding;
    fn state() -> State {
        State {
            threads: HashMap::new(),
            thread_tools: HashMap::new(),
            thread_models: HashMap::new(),
            runs: HashMap::new(),
            resumed: HashSet::new(),
            pending: HashMap::new(),
            proposals: HashMap::new(),
            questions: HashMap::new(),
            question_calls: HashSet::new(),
            question_used_calls: HashSet::new(),
            question_deliveries: HashMap::new(),
            options: HashMap::new(),
            generations: HashMap::new(),
            runtime_refusals: HashMap::new(),
            unconfirmed_exits: HashMap::new(),
            next_seq: 0,
        }
    }
    fn binding(scope: &str) -> ToolBinding {
        serde_json::from_value(json!({"schema":"openbox.tools.binding.v2","binding_id":"b","revision":"r","scope_digest":scope,"tools":[{"name":"read","description":"d","inputSchema":{"type":"object"},"toolkit_id":"k"}]})).unwrap()
    }
    fn completed(s: &mut State, chat: &str, rid: &str, mode: &str) {
        s.next_seq += 1;
        let run = json!({"seq":s.next_seq,"chat_id":chat,"tool_id":"__generic__","state":"completed","thread_id":"t","recovery_identity":{"engine":"codex","mode":mode},"effective_config":{"mode":mode,"model":"m","reasoning_effort":null}});
        let digest = generation_digest(&run);
        let generation = s
            .generations
            .get(chat)
            .and_then(|g| g["generation"].as_u64())
            .unwrap_or(0)
            + 1;
        s.generations.insert(
            chat.into(),
            json!({"generation":generation,"run_id":rid,"seq":s.next_seq,"identity_digest":digest}),
        );
        s.runs.insert(rid.into(), run);
    }

    #[test]
    fn digest_is_independent_of_key_construction_order() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":2,"x":3}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"a":{"x":3,"y":2},"b":1}"#).unwrap();
        assert_eq!(value_digest(&a), value_digest(&b));
        assert_ne!(
            value_digest(&a),
            value_digest(&json!({"a":{"x":3,"y":2},"b":2}))
        );
    }

    #[test]
    fn cold_generation_is_the_latest_settled_run_not_an_arbitrary_one() {
        let mut s = state();
        // Many earlier completed runs: a map search would return any of them.
        for i in 0..32 {
            completed(&mut s, "chat", &format!("{i:032x}"), "read-only");
        }
        let latest = format!("{:032x}", 31);
        for _ in 0..8 {
            let (generation, run) = cold_generation(&s, "chat").unwrap();
            assert_eq!(generation["run_id"], json!(latest));
            assert_eq!(run["seq"], json!(32));
            assert_eq!(generation["generation"], json!(32));
        }
        assert!(validate_recovery_state(&s).is_ok());
    }

    #[test]
    fn cold_generation_refuses_later_unsettled_runs_and_missing_or_altered_records() {
        let mut s = state();
        completed(&mut s, "chat", &"1".repeat(32), "read-only");
        assert!(cold_generation(&s, "chat").is_ok());
        assert_eq!(cold_generation(&s, "other").unwrap_err(), RESTART_REQUIRED);
        // A later failed run (e.g. pre-prompt failure) leaves no settled successor.
        let mut later = s.runs[&"1".repeat(32)].clone();
        s.next_seq += 1;
        later["seq"] = json!(s.next_seq);
        later["state"] = json!("failed");
        s.runs.insert("2".repeat(32), later);
        assert_eq!(cold_generation(&s, "chat").unwrap_err(), RESTART_REQUIRED);
        s.runs.remove(&"2".repeat(32));
        // The record must still describe the exact identity and effective config.
        s.runs.get_mut(&"1".repeat(32)).unwrap()["effective_config"]["mode"] = json!("full-access");
        assert_eq!(cold_generation(&s, "chat").unwrap_err(), RESTART_REQUIRED);
        assert!(validate_recovery_state(&s).is_err());
    }

    #[test]
    fn missing_read_back_is_not_recoverable_and_preprompt_failures_do_not_block() {
        let mut s = state();
        completed(&mut s, "chat", &"1".repeat(32), "read-only");
        let run = s.runs[&"1".repeat(32)].clone();
        assert!(recoverable(&run));
        for field in ["mode", "model"] {
            let mut bad = run.clone();
            bad["effective_config"][field] = Value::Null;
            assert!(!recoverable(&bad), "{field}");
        }
        let mut no_effort = run.clone();
        no_effort["effective_config"]["reasoning_effort"] = Value::Null;
        assert!(recoverable(&no_effort));
        // A later run that provably sent nothing leaves the generation usable.
        let mut nothing_sent = run.clone();
        s.next_seq += 1;
        nothing_sent["seq"] = json!(s.next_seq);
        nothing_sent["state"] = json!("failed");
        nothing_sent["no_request_sent"] = json!(true);
        s.runs.insert("3".repeat(32), nothing_sent);
        assert!(cold_generation(&s, "chat").is_ok());
        s.runs.get_mut(&"3".repeat(32)).unwrap()["no_request_sent"] = json!(false);
        assert!(cold_generation(&s, "chat").is_err());
    }

    #[test]
    fn runtime_answer_separates_identity_from_dispatch() {
        let mut s = state();
        let rid = "a".repeat(32);
        let host = json!({"sha256":"h-at-admission","contract":"openbox.offline.capabilities.v1"});
        let caps = json!({"pupu_tools_multiturn":true,"pupu_tools_cancel":1,"pupu_tools_cold_resume":0,"question":true});
        let runtime = json!({"engine":"codex","components":[],"protocol":{"acp":1},"agent":{"name":"n","version":"v"},"verified_at_unix_ms":1,"host":host,"capabilities":caps,"effective":{"mode":"read-only"}});
        for (dispatch, expect) in [
            ("none", "none"),
            ("unknown", "unknown"),
            ("observed", "observed"),
        ] {
            s.runs.insert(
                rid.clone(),
                json!({"chat_id":"c","runtime":runtime,"dispatch":dispatch}),
            );
            let v = runtime_answer(&s, &rid, "c");
            assert_eq!(v["record"], "found");
            assert_eq!(v["identity"]["status"], "verified");
            assert_eq!(v["dispatch"]["status"], expect);
            // The snapshot persisted at admission, not the answering Host's.
            assert_eq!(v["identity"]["host"], host);
            assert_eq!(v["identity"]["capabilities"], caps);
            assert_eq!(v["identity"]["effective"]["mode"], "read-only");
        }
        // Older records without the full admission snapshot cannot be confirmed.
        let mut partial = runtime.clone();
        partial.as_object_mut().unwrap().remove("host");
        s.runs.insert(
            rid.clone(),
            json!({"chat_id":"c","runtime":partial,"dispatch":"observed"}),
        );
        assert_eq!(
            runtime_answer(&s, &rid, "c")["identity"]["status"],
            "unconfirmed"
        );
        s.runs.insert(rid.clone(), json!({"chat_id":"c"}));
        let v = runtime_answer(&s, &rid, "c");
        assert_eq!(v["identity"]["status"], "unconfirmed");
        assert_eq!(v["dispatch"]["status"], "unknown");
        // A foreign chat never sees the record.
        assert_eq!(runtime_answer(&s, &rid, "other")["record"], "not_found");
        assert!(runtime_answer(&s, &rid, "other").get("identity").is_none());
    }
    #[test]
    fn gate_refusal_keeps_its_run_id_and_full_binding() {
        let mut s = state();
        let rid = "b".repeat(32);
        let binding = json!({"schema":"openbox.tools.binding.v2","scope_digest":"s1"});
        let attachments = json!([{"sha256":"x"}]);
        let base = || {
            (
                json!(null),
                binding.clone(),
                Some("high"),
                attachments.clone(),
            )
        };
        let digest =
            |text: &str,
             model: Option<&str>,
             tool: Option<&str>,
             skill: &Value,
             tb: &Value,
             effort: Option<&str>,
             att: &Value| { intent_digest(text, model, tool, skill, tb, effort, att) };
        let (skill, tb, effort, att) = base();
        let original = digest(
            "hi",
            Some("m"),
            Some("__generic__"),
            &skill,
            &tb,
            effort,
            &att,
        );
        let r = json!({"chat_id":"c","intent_sha256":original,"code":crate::offline_acp_process::RUNTIME_IDENTITY_MISMATCH,"engine":"claude","mismatched_roles":["adapter"],"checked_at_unix_ms":2});
        assert!(valid_runtime_refusal(&r));
        s.runtime_refusals.insert(rid.clone(), r);
        let v = runtime_answer(&s, &rid, "c");
        assert_eq!(v["identity"]["status"], "refused");
        assert_eq!(v["dispatch"]["status"], "none");
        // Same request: the original refusal, even after the assets are fixed.
        assert_eq!(
            refusal_outcome(&s, &rid, "c", &original).as_deref(),
            Some(crate::offline_acp_process::RUNTIME_IDENTITY_MISMATCH)
        );
        // Changing any bound field is a conflict.
        let changed = [
            digest(
                "other",
                Some("m"),
                Some("__generic__"),
                &skill,
                &tb,
                effort,
                &att,
            ),
            digest(
                "hi",
                Some("m2"),
                Some("__generic__"),
                &skill,
                &tb,
                effort,
                &att,
            ),
            digest("hi", Some("m"), None, &skill, &tb, effort, &att),
            digest(
                "hi",
                Some("m"),
                Some("__generic__"),
                &json!({"name":"s"}),
                &tb,
                effort,
                &att,
            ),
            digest(
                "hi",
                Some("m"),
                Some("__generic__"),
                &skill,
                &json!({"schema":"openbox.tools.binding.v2","scope_digest":"s2"}),
                effort,
                &att,
            ),
            digest(
                "hi",
                Some("m"),
                Some("__generic__"),
                &skill,
                &tb,
                Some("low"),
                &att,
            ),
            digest(
                "hi",
                Some("m"),
                Some("__generic__"),
                &skill,
                &tb,
                effort,
                &json!([]),
            ),
        ];
        for intent in changed {
            assert_ne!(intent, original);
            assert_eq!(
                refusal_outcome(&s, &rid, "c", &intent).as_deref(),
                Some("run identity conflict")
            );
        }
        assert_eq!(
            refusal_outcome(&s, &rid, "d", &original).as_deref(),
            Some("run identity conflict")
        );
        assert!(refusal_outcome(&s, &"c".repeat(32), "c", &original).is_none());
        assert!(s.runtime_refusals.contains_key(&rid));
        assert_eq!(
            runtime_answer(&s, &"c".repeat(32), "c")["record"],
            "not_found"
        );
        let mut extra = s.runtime_refusals[&rid].clone();
        extra["sha256"] = json!("x");
        assert!(!valid_runtime_refusal(&extra));
        let mut bad_role = s.runtime_refusals[&rid].clone();
        bad_role["mismatched_roles"] = json!(["../x"]);
        assert!(!valid_runtime_refusal(&bad_role));
    }
    #[test]
    fn dispatch_is_observed_only_on_the_correlated_response() {
        assert_eq!(
            dispatch_after_prompt(&Ok(json!({"stopReason":"end_turn"}))),
            Some("observed")
        );
        // Written to the pipe but never answered, timed out, or disconnected.
        for error in [
            "ACP request timed out; outcome unknown",
            "ACP connection closed",
            "ACP error: {\"code\":-32603}",
        ] {
            assert_eq!(dispatch_after_prompt(&Err(error.to_owned())), None);
        }
    }
    #[test]
    fn gate_refusal_codes_are_stable() {
        use crate::offline_acp_process::{
            PROTOCOL_UNSUPPORTED, RUNTIME_IDENTITY_MISMATCH, gate_refusal,
        };
        assert_eq!(
            gate_refusal("OPENBOX_RUNTIME_IDENTITY_MISMATCH:cli"),
            Some((RUNTIME_IDENTITY_MISMATCH, vec!["cli".to_owned()]))
        );
        assert_eq!(
            gate_refusal("OPENBOX_PROTOCOL_UNSUPPORTED: unexpected"),
            Some((PROTOCOL_UNSUPPORTED, vec![]))
        );
        assert_eq!(gate_refusal("ACP connection closed"), None);
    }
    #[test]
    fn persisted_generation_records_are_closed_and_consistent() {
        let mut s = state();
        completed(&mut s, "chat", &"1".repeat(32), "read-only");
        assert!(validate_recovery_state(&s).is_ok());
        let good = s.generations["chat"].clone();
        for (key, value) in [
            ("generation", json!(0)),
            ("seq", json!(9)),
            ("run_id", json!("2".repeat(32))),
            ("identity_digest", json!("0".repeat(64))),
            ("extra", json!(true)),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            s.generations.insert("chat".into(), bad);
            assert!(validate_recovery_state(&s).is_err(), "{key}");
        }
        s.generations.insert("chat".into(), good.clone());
        s.generations.insert("elsewhere".into(), good);
        assert!(validate_recovery_state(&s).is_err());
        s.generations.remove("elsewhere");
        s.next_seq = 0;
        assert!(validate_recovery_state(&s).is_err());
    }

    #[test]
    fn identity_binds_engine_closure_scope_tools_and_skill() {
        let dir = tempfile::tempdir().unwrap();
        let base = recovery_identity("codex", dir.path(), &binding(&"a".repeat(64)), &Value::Null)
            .unwrap();
        assert_eq!(
            base,
            recovery_identity("codex", dir.path(), &binding(&"a".repeat(64)), &Value::Null)
                .unwrap()
        );
        assert_eq!(
            base["closure"],
            crate::offline_acp_process::pinned_closure("codex").unwrap()
        );
        assert_eq!(base["native_config"]["permission_mode"], "read-only");
        let differs = [
            recovery_identity(
                "claude",
                dir.path(),
                &binding(&"a".repeat(64)),
                &Value::Null,
            )
            .unwrap(),
            recovery_identity("codex", dir.path(), &binding(&"b".repeat(64)), &Value::Null)
                .unwrap(),
            recovery_identity(
                "codex",
                dir.path(),
                &binding(&"a".repeat(64)),
                &json!({"skill_revision":"x"}),
            )
            .unwrap(),
            recovery_identity(
                "codex",
                tempfile::tempdir().unwrap().path(),
                &binding(&"a".repeat(64)),
                &Value::Null,
            )
            .unwrap(),
        ];
        for other in differs {
            assert_ne!(base, other);
        }
        let mut changed = binding(&"a".repeat(64));
        changed.tools[0].description = "other".into();
        assert_ne!(
            base,
            recovery_identity("codex", dir.path(), &changed, &Value::Null).unwrap()
        );
        assert!(
            recovery_identity(
                "unknown",
                dir.path(),
                &binding(&"a".repeat(64)),
                &Value::Null
            )
            .is_err()
        );
    }

    #[test]
    fn effective_config_reads_unique_current_values_only() {
        let options = json!({"configOptions":[
            {"id":"mode","category":"mode","type":"select","currentValue":"read-only","options":[]},
            {"id":"model","category":"model","type":"select","currentValue":"m1","options":[]},
            {"id":"effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"high","name":"High"}]}
        ]});
        assert_eq!(
            effective_config(&options),
            json!({"mode":"read-only","model":"m1","reasoning_effort":"high"})
        );
        let mut ambiguous = options.clone();
        ambiguous["configOptions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"mode","currentValue":"default"}));
        assert_eq!(effective_config(&ambiguous)["mode"], Value::Null);
        assert_eq!(
            effective_config(&json!({})),
            json!({"mode":null,"model":null,"reasoning_effort":null})
        );
    }
}

#[cfg(test)]
mod start_registry_tests {
    use super::*;
    fn fresh(r: &StartRegistry, rid: &str, chat: &str) -> tokio::sync::watch::Receiver<bool> {
        match r.register(rid, chat, false) {
            Registered::Fresh(rx) => rx,
            _ => panic!("expected fresh registration"),
        }
    }
    fn cancelled() -> Value {
        cancel_response("cancelled", "not_applicable", "unchanged")
    }

    #[test]
    fn stop_before_start_is_remembered_and_refuses_the_late_start() {
        // R1 ordering: Stop for an unseen run, then its start arrives.
        let r = StartRegistry::default();
        assert_eq!(r.stop("x", "a", false), StopDecision::Result(cancelled()));
        assert!(matches!(
            r.register("x", "a", false),
            Registered::Refused(CANCELLED_BEFORE_DISPATCH)
        ));
        assert!(!r.fence("x"), "a tombstoned run can never pass the fence");
        assert_eq!(r.stop("x", "a", false), StopDecision::Result(cancelled()));
    }

    #[test]
    fn start_before_stop_is_cancelled_and_can_never_reach_the_fence() {
        // R1 ordering reversed, at every pre-dispatch phase.
        for admitted in [false, true] {
            let r = StartRegistry::default();
            let rx = fresh(&r, "x", "a");
            if admitted {
                assert!(r.admit("x"));
            }
            assert_eq!(r.stop("x", "a", false), StopDecision::Wait);
            assert!(*rx.borrow(), "start is signalled");
            assert!(!r.admit("x"));
            assert!(!r.fence("x"), "Stop accepted => dispatch impossible");
            assert!(r.cancelling("x"));
            assert_eq!(r.result("x", "a"), None);
            r.complete_cancel("x", cancelled());
            assert_eq!(r.result("x", "a"), Some(cancelled()));
            r.finish("x");
            assert_eq!(r.stop("x", "a", false), StopDecision::Result(cancelled()));
            assert!(matches!(
                r.register("x", "a", false),
                Registered::Refused(_)
            ));
        }
    }

    #[test]
    fn fence_before_stop_routes_stop_to_the_recorded_run() {
        let r = StartRegistry::default();
        let _rx = fresh(&r, "x", "a");
        assert!(r.admit("x"));
        assert!(r.fence("x"));
        assert_eq!(r.stop("x", "a", true), StopDecision::UseRun);
        assert!(!r.cancelling("x"));
        r.finish("x");
        assert_eq!(r.stop("x", "a", true), StopDecision::UseRun);
    }

    #[test]
    fn every_stop_record_is_bound_to_its_chat() {
        // R2: tombstone, queued start, and completed cancellation.
        let r = StartRegistry::default();
        assert_eq!(
            r.stop("tomb", "a", false),
            StopDecision::Result(cancelled())
        );
        let _q = fresh(&r, "queued", "a");
        let _c = fresh(&r, "done", "a");
        assert_eq!(r.stop("done", "a", false), StopDecision::Wait);
        r.complete_cancel("done", cancelled());
        for rid in ["tomb", "queued", "done"] {
            assert_eq!(
                r.stop(rid, "b", false),
                StopDecision::Refused("run identity conflict"),
                "{rid}"
            );
            assert!(
                matches!(
                    r.register(rid, "b", false),
                    Registered::Refused("run identity conflict")
                ),
                "{rid}"
            );
            assert_eq!(r.result(rid, "b"), None, "{rid}");
        }
        assert!(!r.cancelling("queued"), "foreign Stop must not cancel");
        assert_eq!(
            r.stop("done", "a", false),
            StopDecision::Result(cancelled())
        );
    }

    #[test]
    fn stop_during_a_failing_starts_cleanup_still_gets_a_result() {
        // N1: the start already failed on its own and is cleaning up when Stop
        // arrives; settling must complete the Stop, not leave Cancelling.
        let r = StartRegistry::default();
        let _rx = fresh(&r, "x", "a");
        assert!(r.admit("x"));
        assert_eq!(r.stop("x", "a", false), StopDecision::Wait);
        let outcome = cancel_response("cancelled", "confirmed", "unchanged");
        assert!(r.seal("x"));
        // Sealed but not yet published: the Stop keeps waiting while the start
        // rolls back its durable state.
        assert_eq!(r.result("x", "a"), None);
        r.complete_cancel("x", outcome.clone());
        assert_eq!(r.result("x", "a"), Some(outcome.clone()));
        assert_eq!(r.stop("x", "a", false), StopDecision::Result(outcome));
        // Without a Stop, settling removes the entry and nothing is cancelled.
        let _rx = fresh(&r, "y", "a");
        assert!(r.admit("y"));
        assert!(!r.seal("y"));
        assert!(matches!(r.register("y", "a", false), Registered::Fresh(_)));
        // A start stopped while queued keeps its recorded result.
        let _rx = fresh(&r, "z", "a");
        assert_eq!(r.stop("z", "a", false), StopDecision::Wait);
        r.complete_cancel("z", cancelled());
        assert!(r.seal("z"));
        assert_eq!(r.result("z", "a"), Some(cancelled()));
    }

    #[test]
    fn final_stop_records_are_compacted_never_forgotten() {
        let r = StartRegistry::default();
        let _live = fresh(&r, "live", "a");
        for i in 0..MAX_STOP_TOMBSTONES + 3 {
            assert_eq!(
                r.stop(&format!("t{i}"), "a", false),
                StopDecision::Result(cancelled())
            );
        }
        let entries = r.lock();
        assert_eq!(r.archive.lock().unwrap().len(), 3);
        let finals = entries
            .values()
            .filter(|e| matches!(e.phase, StartPhase::Cancelled(_)))
            .count();
        assert_eq!(finals, MAX_STOP_TOMBSTONES);
        assert!(!entries.contains_key("t0") && !entries.contains_key("t2"));
        assert!(entries.contains_key(&format!("t{}", MAX_STOP_TOMBSTONES + 2)));
        assert!(
            entries.contains_key("live"),
            "live starts are never evicted"
        );
        drop(entries);
        // Evicted records are archived, never forgotten: the late start of an
        // evicted run ID is still refused, its Stop still answers the same,
        // and another chat is still refused.
        assert!(matches!(
            r.register("t0", "a", false),
            Registered::Refused(CANCELLED_BEFORE_DISPATCH)
        ));
        assert_eq!(r.stop("t0", "a", false), StopDecision::Result(cancelled()));
        assert_eq!(r.result("t0", "a"), Some(cancelled()));
        assert_eq!(
            r.stop("t0", "b", false),
            StopDecision::Refused("run identity conflict")
        );
        assert!(matches!(
            r.register("t0", "b", false),
            Registered::Refused("run identity conflict")
        ));
        assert!(!r.fence("t0"));
        // A Stop always gets an answer; the queued start stays stoppable.
        assert_eq!(r.stop("live", "a", false), StopDecision::Wait);
        r.complete_cancel("live", cancelled());
        assert_eq!(r.result("live", "a"), Some(cancelled()));
    }

    fn follow(r: &StartRegistry, rid: &str) -> (tokio::sync::watch::Receiver<bool>, u64) {
        match r.register(rid, "a", false) {
            Registered::Duplicate(Some(original)) => original,
            _ => panic!("expected to follow a pending original"),
        }
    }

    #[test]
    fn duplicates_follow_while_the_original_is_pending() {
        let r = StartRegistry::default();
        let _rx = fresh(&r, "x", "a");
        let (_, x) = follow(&r, "x");
        assert!(r.pending("x", x), "queued");
        assert!(r.admit("x"));
        assert!(r.pending("x", x), "admitted");
        assert!(r.fence("x"));
        assert!(!r.pending("x", x), "dispatched: duplicate replays the run");
        let _rx = fresh(&r, "y", "a");
        let (_, y) = follow(&r, "y");
        assert_eq!(r.stop("y", "a", false), StopDecision::Wait);
        assert!(r.pending("y", y), "cancelling: duplicate keeps following");
        r.complete_cancel("y", cancelled());
        assert!(!r.pending("y", y));
        let _rx = fresh(&r, "z", "a");
        let (_, z) = follow(&r, "z");
        assert!(!r.seal("z"));
        assert!(!r.pending("z", z), "sealed: duplicate re-evaluates");
    }

    #[test]
    fn a_duplicate_never_follows_a_stale_signal_or_a_later_registration() {
        // C1: original O fails before the fence and is removed; duplicate D1
        // re-registers the run ID; duplicate D2 still holds O's subscription.
        let r = StartRegistry::default();
        let o = fresh(&r, "x", "a");
        let (mut d2_signal, o_order) = follow(&r, "x");
        assert!(r.admit("x"));
        assert!(!r.seal("x"), "O failed on its own and left");
        drop(o);
        let _d1 = fresh(&r, "x", "a");
        // D2's followed registration is no longer pending although the run ID
        // has a pending entry again: D2 must stop following O, not spin.
        assert!(!r.pending("x", o_order));
        assert!(r.has_changed_or_closed(&mut d2_signal));
        // Re-evaluating, D2 follows D1 by its own order and D1's Stop signal.
        let (d1_signal, d1_order) = follow(&r, "x");
        assert_ne!(d1_order, o_order);
        assert!(r.pending("x", d1_order));
        assert_eq!(r.stop("x", "a", false), StopDecision::Wait);
        assert!(*d1_signal.borrow(), "D2 now ends with D1's Stop");
    }

    #[test]
    fn archived_outcomes_never_decode_an_unknown_effect_as_unchanged() {
        for (status, cleanup, effects) in STOP_OUTCOMES {
            let result = cancel_response(status, cleanup, effects);
            assert_eq!(decode_outcome(encode_outcome(&result)), result);
        }
        let odd = cancel_response("cancelled", "confirmed", "unknown");
        assert_eq!(
            decode_outcome(encode_outcome(&odd)),
            cancel_response("unknown", "unconfirmed", "unknown")
        );
        assert_eq!(decode_outcome(200)["effects"], "unknown");
    }

    #[test]
    fn recorded_or_duplicate_starts_are_not_registered_twice() {
        let r = StartRegistry::default();
        assert!(matches!(
            r.register("x", "a", true),
            Registered::Duplicate(None)
        ));
        let _rx = fresh(&r, "y", "a");
        let (follow, _) = follow(&r, "y");
        assert_eq!(r.stop("y", "a", false), StopDecision::Wait);
        assert!(*follow.borrow());
        r.complete_cancel("y", cancelled());
        assert!(r.seal("y"));
        let _ = r.result("y", "a");
        let r = StartRegistry::default();
        let _rx = fresh(&r, "y", "a");
        r.finish("y");
        assert!(matches!(r.register("y", "a", false), Registered::Fresh(_)));
    }
}

/// Pre-dispatch gate driven through the production `AcpSessions::new` and
/// `start()` with a local ACP stub bound to explicit test digests (test target
/// only). Prompts are counted by the stub itself. These are fixture results,
/// recorded separately from integration evidence on the pinned assets.
#[cfg(test)]
mod dispatch_gate_fixture_tests {
    use super::*;
    use crate::offline_acp_process::{
        PROTOCOL_UNSUPPORTED, ProcessConfig, RUNTIME_IDENTITY_MISMATCH, TEST_PINS,
    };
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        assets: PathBuf,
        adapter_dir: PathBuf,
    }
    fn digest(path: &Path) -> String {
        format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
    }
    fn fixture(mode: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let root = base.join("profile");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let assets = base.join("assets");
        let adapter_dir = assets.join("claude-v0.113.0");
        fs::create_dir_all(&adapter_dir).unwrap();
        let stub = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_acp_adapter.py");
        let adapter = adapter_dir.join("claude-agent-acp");
        fs::copy(stub, &adapter).unwrap();
        fs::set_permissions(&adapter, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = adapter_dir.join("claude");
        fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(adapter_dir.join("fake-mode"), mode).unwrap();
        Fixture {
            _dir: dir,
            root,
            assets,
            adapter_dir,
        }
    }
    fn pin(f: &Fixture, tamper_adapter: bool) {
        let mut pins = HashMap::new();
        let adapter = digest(&f.adapter_dir.join("claude-agent-acp"));
        pins.insert(
            "adapter".to_owned(),
            if tamper_adapter {
                "0".repeat(64)
            } else {
                adapter
            },
        );
        pins.insert("cli".to_owned(), digest(&f.adapter_dir.join("claude")));
        *TEST_PINS.lock().unwrap() = Some(pins);
    }
    fn config(f: &Fixture, chat_capabilities: bool) -> SessionConfig {
        SessionConfig {
            process: ProcessConfig {
                engine: "claude".into(),
                assets: f.assets.clone(),
                node: None,
                private_root: f.root.clone(),
                model_port: 0,
                official: true,
                official_chat: true,
                pupu_chat: false,
                owned_broker: false,
            },
            state_dir: f.root.join("chat-state"),
            engine: "claude".into(),
            mcp: PathBuf::new(),
            vfkit: PathBuf::new(),
            iso: PathBuf::new(),
            official_chat: true,
            pupu_chat: false,
            chat_capabilities,
            cold_resume: false,
        }
    }
    /// Checks an H4 answer against the committed v1 sample of the same name
    /// (release/h4-samples, read by the strict consumer test); only the
    /// refusal timestamp may differ. With OPENBOX_H4_SAMPLES_DIR set, also
    /// writes the answer there to refresh the samples.
    fn dump_h4(name: &str, answer: &Value) {
        let committed = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("release/h4-samples")
            .join(format!("{name}.json"));
        let mut expected: Value =
            serde_json::from_str(&fs::read_to_string(committed).unwrap()).unwrap();
        let mut actual = answer.clone();
        for v in [&mut expected, &mut actual] {
            if let Some(identity) = v.get_mut("identity").and_then(Value::as_object_mut) {
                identity.remove("checked_at_unix_ms");
            }
        }
        assert_eq!(actual, expected, "H4 sample {name} drifted");
        if let Some(dir) = std::env::var_os("OPENBOX_H4_SAMPLES_DIR") {
            fs::write(
                Path::new(&dir).join(format!("{name}.json")),
                serde_json::to_string_pretty(answer).unwrap() + "\n",
            )
            .unwrap();
        }
    }
    async fn builder_start(s: &Arc<AcpSessions>, rid: &str) -> Result<Value, String> {
        builder_start_with(s, rid, vec![]).await
    }
    fn sessions_created(f: &Fixture) -> Vec<String> {
        fs::read_to_string(f.adapter_dir.join("sessions.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn adapters_started(f: &Fixture) -> usize {
        fs::read_to_string(f.adapter_dir.join("init.log"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
    async fn builder_start_with(
        s: &Arc<AcpSessions>,
        rid: &str,
        parts: Vec<crate::prompt_parts::PromptPart>,
    ) -> Result<Value, String> {
        builder_start_in(s, "chat-t", rid, parts).await
    }
    async fn wait_state(s: &Arc<AcpSessions>, chat: &str, rid: &str, want: &str) -> Value {
        let mut polled = Value::Null;
        for _ in 0..100 {
            polled = s.poll(rid, chat).await.unwrap();
            if polled["state"] == want {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        polled
    }
    async fn builder_start_in(
        s: &Arc<AcpSessions>,
        chat: &str,
        rid: &str,
        parts: Vec<crate::prompt_parts::PromptPart>,
    ) -> Result<Value, String> {
        let binding: crate::generic_broker::ToolBinding = serde_json::from_value(json!({
            "schema":"openbox.tools.binding.v1","binding_id":format!("builder-{}", &rid[..8]),"revision":"r1",
            "tools":[{"name":"read_file","description":"Read a file","inputSchema":{"type":"object"},"toolkit_id":"builder"}]
        }))
        .unwrap();
        // Boxed: the long gate test awaits many starts, and a debug build
        // keeps every inline start future in its own stack slot.
        Box::pin(s.start(
            chat,
            "hello",
            rid,
            None,
            None,
            None,
            Some(binding),
            None,
            parts,
        ))
        .await
    }
    fn state_root(f: &Fixture) -> PathBuf {
        f.root.join("chat-state")
    }
    fn prompts(f: &Fixture) -> usize {
        fs::read_to_string(f.adapter_dir.join("prompts.log"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
    /// Drops a shut-down Host only once nothing else holds it. Its state
    /// lock is released when the last reference goes, and the event tasks
    /// (official process events, per-run tasks) end on their own after
    /// shutdown, so a reopen right after `drop` can race them on a slow
    /// runner. This waits for those references to go and fails the test if
    /// one is still held after 10 s.
    async fn close(s: Arc<AcpSessions>) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while Arc::strong_count(&s) > 1 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "Host still referenced {} times after shutdown",
                Arc::strong_count(&s)
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        drop(s);
    }
    async fn sessions(f: &Fixture) -> Result<Arc<AcpSessions>, String> {
        sessions_with(f, false).await
    }
    async fn sessions_with(f: &Fixture, caps: bool) -> Result<Arc<AcpSessions>, String> {
        fs::create_dir_all(f.root.join("chat-state")).unwrap();
        fs::set_permissions(f.root.join("chat-state"), fs::Permissions::from_mode(0o700)).unwrap();
        Box::pin(AcpSessions::new(config(f, caps))).await
    }
    async fn start(s: &Arc<AcpSessions>, rid: &str) -> Result<Value, String> {
        Box::pin(s.start("chat-1", "hello", rid, None, None, None, None, None, vec![])).await
    }

    // One test: the digest override is process-global.
    #[tokio::test]
    async fn gate_refuses_before_any_native_prompt() {
        // Exercise the official chat path with a correlated ACP error frame.
        for (mode, expected) in [
            ("prompt-auth-required", "OPENBOX_AUTH_REQUIRED"),
            ("prompt-auth-lookalike", "OPENBOX_PROVIDER_ERROR"),
        ] {
            let f = fixture(mode);
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let rid = "3".repeat(32);
            builder_start(&s, &rid).await.expect("started");
            let polled = wait_state(&s, "chat-t", &rid, "unknown").await;
            assert_eq!(polled["state"], "unknown", "{polled}");
            assert_eq!(polled["error"], expected);
            assert_eq!(
                s.runtime(&rid, "chat-t").await.unwrap()["dispatch"]["status"],
                "unknown"
            );
            assert_eq!(prompts(&f), 1);
            let _ = s.shutdown().await;
        }

        // O1 (fixture): adapter bytes differ from the pin.
        let f = fixture("ok");
        pin(&f, true);
        let error = sessions(&f).await.err().expect("refused");
        assert_eq!(error, format!("{RUNTIME_IDENTITY_MISMATCH}:adapter"));
        assert_eq!(prompts(&f), 0);

        // O3 (fixture): unsupported ACP protocol at initialize.
        let f = fixture("protocol-v2");
        pin(&f, false);
        let error = sessions(&f).await.err().expect("refused");
        assert!(error.starts_with(PROTOCOL_UNSUPPORTED), "{error}");
        assert_eq!(prompts(&f), 0);

        // O4 (fixture): the effective mode cannot be established.
        let f = fixture("mode-refused");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let rid = "4".repeat(32);
        assert_eq!(start(&s, &rid).await, Err(MODE_UNAVAILABLE.into()));
        assert_eq!(prompts(&f), 0);
        let answer = s.runtime(&rid, "chat-1").await.unwrap();
        assert_eq!(answer["record"], "found");
        assert_eq!(answer["identity"]["status"], "refused", "{answer}");
        assert_eq!(answer["identity"]["code"], MODE_UNAVAILABLE);
        assert_eq!(answer["dispatch"]["status"], "none");
        // Mode fixed: the same run ID still returns its original refusal,
        // a changed request with that ID conflicts, and only a new run ID
        // that the user starts can dispatch.
        fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
        assert_eq!(start(&s, &rid).await, Err(MODE_UNAVAILABLE.into()));
        assert_eq!(
            s.start(
                "chat-1",
                "changed",
                &rid,
                None,
                None,
                None,
                None,
                None,
                vec![]
            )
            .await,
            Err("run identity conflict".into())
        );
        assert_eq!(prompts(&f), 0);
        assert_eq!(
            s.runtime(&rid, "chat-1").await.unwrap()["identity"]["status"],
            "refused"
        );
        let _ = s.shutdown().await;

        // O4 (fixture): the adapter accepts the request but reads back a
        // wrong or missing mode. Same refusal, zero prompts.
        for (mode, rid) in [
            ("mode-wrong", "8".repeat(32)),
            ("mode-missing", "9".repeat(32)),
        ] {
            let f = fixture(mode);
            pin(&f, false);
            let s = sessions(&f).await.expect("gate passes");
            assert_eq!(
                start(&s, &rid).await,
                Err(MODE_UNAVAILABLE.into()),
                "{mode}"
            );
            assert_eq!(prompts(&f), 0, "{mode}");
            let answer = s.runtime(&rid, "chat-1").await.unwrap();
            assert_eq!(answer["identity"]["code"], MODE_UNAVAILABLE, "{mode}");
            assert_eq!(answer["dispatch"]["status"], "none", "{mode}");
            let _ = s.shutdown().await;
        }

        // O1 (fixture) on an already started Host: a Builder tool run spawns
        // its own adapter, whose bytes no longer match. The original run ID
        // reads refused / none, a retry keeps the refusal, zero prompts.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let adapter = f.adapter_dir.join("claude-agent-acp");
        let mut bytes = fs::read(&adapter).unwrap();
        bytes.push(b'\n');
        fs::write(&adapter, bytes).unwrap();
        let binding: crate::generic_broker::ToolBinding = serde_json::from_value(json!({
            "schema":"openbox.tools.binding.v1","binding_id":"builder","revision":"r1",
            "tools":[{"name":"read_file","description":"Read a file","inputSchema":{"type":"object"},"toolkit_id":"builder"}]
        }))
        .unwrap();
        let rid = "b".repeat(32);
        let tool_start = || {
            s.start(
                "chat-t",
                "hello",
                &rid,
                None,
                None,
                None,
                Some(binding.clone()),
                None,
                vec![],
            )
        };
        assert_eq!(tool_start().await, Err(RUNTIME_IDENTITY_MISMATCH.into()));
        assert_eq!(tool_start().await, Err(RUNTIME_IDENTITY_MISMATCH.into()));
        assert_eq!(prompts(&f), 0);
        let answer = s.runtime(&rid, "chat-t").await.unwrap();
        assert_eq!(answer["identity"]["status"], "refused", "{answer}");
        assert_eq!(answer["identity"]["mismatched_roles"], json!(["adapter"]));
        assert_eq!(answer["dispatch"]["status"], "none");
        let _ = s.shutdown().await;

        // O4 (fixture): the mode read back right after it was set is fine,
        // but the later model change degrades or drops it. The last
        // read-back decides: refused on the original run ID, zero prompts.
        for (mode, rid) in [
            ("model-degrades-mode", "c".repeat(32)),
            ("model-drops-mode", "d".repeat(32)),
        ] {
            let f = fixture(mode);
            pin(&f, false);
            let s = sessions(&f).await.expect("gate passes");
            let begin = || {
                s.start(
                    "chat-1",
                    "hello",
                    &rid,
                    Some("m2"),
                    None,
                    None,
                    None,
                    None,
                    vec![],
                )
            };
            assert_eq!(begin().await, Err(MODE_UNAVAILABLE.into()), "{mode}");
            assert_eq!(begin().await, Err(MODE_UNAVAILABLE.into()), "{mode}");
            assert_eq!(prompts(&f), 0, "{mode}");
            let answer = s.runtime(&rid, "chat-1").await.unwrap();
            assert_eq!(answer["identity"]["status"], "refused", "{mode} {answer}");
            assert_eq!(answer["dispatch"]["status"], "none", "{mode}");
            let _ = s.shutdown().await;
        }

        // Official path, positive: the last read-back (mode, model, effort)
        // is what H4 reports.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let rid = "e".repeat(32);
        s.start(
            "chat-1",
            "hello",
            &rid,
            Some("m2"),
            None,
            None,
            None,
            Some("low"),
            vec![],
        )
        .await
        .expect("started");
        let answer = s.runtime(&rid, "chat-1").await.unwrap();
        assert_eq!(
            answer["identity"]["effective"],
            json!({"mode":"default","model":"m2","reasoning_effort":"low"}),
            "{answer}"
        );
        let _ = s.shutdown().await;

        // Durability, injected at each entry point before and after
        // state.json is replaced.
        // Refusal, not written: unpublished here and after a restart.
        let f = fixture("mode-refused");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let rid = "1".repeat(32);
        inject_save_fault(&state_root(&f), "refusal", SaveFault::BeforeReplace);
        assert_ne!(start(&s, &rid).await, Err(MODE_UNAVAILABLE.into()));
        assert_eq!(
            s.runtime(&rid, "chat-1").await.unwrap()["record"],
            "not_found"
        );
        // Refusal, replaced but not proven durable: kept here, read back
        // after a restart, and the run ID keeps refusing.
        let rid2 = "2".repeat(32);
        inject_save_fault(&state_root(&f), "refusal", SaveFault::AfterReplace);
        assert_ne!(start(&s, &rid2).await, Err(MODE_UNAVAILABLE.into()));
        assert_eq!(
            s.runtime(&rid2, "chat-1").await.unwrap()["identity"]["status"],
            "refused"
        );
        assert_eq!(start(&s, &rid2).await, Err(MODE_UNAVAILABLE.into()));
        assert_eq!(prompts(&f), 0);
        // Control: while this Host is alive, a second Host on the same
        // state is refused by the real lock; `close` must not mask that.
        assert_eq!(
            sessions(&f).await.err().as_deref(),
            Some("state already locked")
        );
        let _ = s.shutdown().await;
        close(s).await;
        let s = sessions(&f).await.expect("restart");
        assert_eq!(
            s.runtime(&rid, "chat-1").await.unwrap()["record"],
            "not_found"
        );
        assert_eq!(
            s.runtime(&rid2, "chat-1").await.unwrap()["identity"]["status"],
            "refused"
        );
        assert_eq!(start(&s, &rid2).await, Err(MODE_UNAVAILABLE.into()));
        let _ = s.shutdown().await;

        // Write-ahead before the prompt fails: nothing is sent, the run is
        // settled the same way before and after a restart, Stop reports the
        // actual cleanup, and the run ID only replays.
        for (fault, rid, state, dispatch) in [
            (SaveFault::BeforeReplace, "3".repeat(32), "failed", "none"),
            (
                SaveFault::AfterReplace,
                "4".repeat(32),
                "unknown",
                "unknown",
            ),
        ] {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions(&f).await.expect("gate passes");
            inject_save_fault(&state_root(&f), "write_ahead", fault);
            assert!(start(&s, &rid).await.is_err(), "{fault:?}");
            let polled = s.poll(&rid, "chat-1").await.unwrap();
            assert_eq!(polled["state"], state, "{fault:?} {polled}");
            assert_eq!(
                s.runtime(&rid, "chat-1").await.unwrap()["dispatch"]["status"],
                dispatch,
                "{fault:?}"
            );
            // No per-run adapter on the official path: nothing to clean up.
            assert_eq!(
                s.cancel("chat-1", &rid).await.unwrap(),
                cancel_response("cancelled", "not_applicable", "unchanged")
            );
            let _ = start(&s, &rid).await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(prompts(&f), 0, "{fault:?}");
            let _ = s.shutdown().await;
            close(s).await;
            let s = sessions(&f).await.expect("restart");
            let polled = s.poll(&rid, "chat-1").await.unwrap();
            let after = s.runtime(&rid, "chat-1").await.unwrap();
            assert_eq!(polled["state"], state, "{fault:?} restart {polled}");
            assert_eq!(
                after["dispatch"]["status"], dispatch,
                "{fault:?} restart {after}"
            );
            let _ = start(&s, &rid).await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(prompts(&f), 0, "{fault:?}");
            if fault == SaveFault::BeforeReplace {
                // The chat is free: a new run ID is admitted and dispatched.
                let next = "f".repeat(32);
                start(&s, &next).await.expect("new run admitted");
                for _ in 0..100 {
                    if prompts(&f) == 1 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                assert_eq!(prompts(&f), 1);
            }
            let _ = s.shutdown().await;
        }
        // An older record without `dispatch` stays uncertain after a restart,
        // and one that says `none` is settled as not dispatched.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let (legacy, none) = ("1".repeat(32), "2".repeat(32));
        for rid in [&legacy, &none] {
            start(&s, rid).await.expect("started");
            for _ in 0..100 {
                if s.poll(rid, "chat-1").await.unwrap()["state"] == "completed" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
        let _ = s.shutdown().await;
        close(s).await;
        let path = state_root(&f).join("state.json");
        let mut journal: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        journal["runs"][&legacy]["state"] = json!("running");
        journal["runs"][&legacy]
            .as_object_mut()
            .unwrap()
            .remove("dispatch");
        journal["runs"][&none]["state"] = json!("running");
        journal["runs"][&none]["dispatch"] = json!("none");
        fs::write(&path, journal.to_string()).unwrap();
        let s = sessions(&f).await.expect("restart");
        assert_eq!(s.poll(&legacy, "chat-1").await.unwrap()["state"], "unknown");
        assert_eq!(
            s.runtime(&legacy, "chat-1").await.unwrap()["dispatch"]["status"],
            "unknown"
        );
        assert_eq!(s.poll(&none, "chat-1").await.unwrap()["state"], "failed");
        let _ = s.shutdown().await;

        // Builder tool run: the write-ahead save fails and Stop reports that
        // the run's own adapter process exited.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let binding: crate::generic_broker::ToolBinding = serde_json::from_value(json!({
            "schema":"openbox.tools.binding.v1","binding_id":"builder","revision":"r1",
            "tools":[{"name":"read_file","description":"Read a file","inputSchema":{"type":"object"},"toolkit_id":"builder"}]
        }))
        .unwrap();
        let rid = "3".repeat(32);
        inject_save_fault(&state_root(&f), "write_ahead", SaveFault::BeforeReplace);
        let error = s
            .start(
                "chat-t",
                "hello",
                &rid,
                None,
                None,
                None,
                Some(binding),
                None,
                vec![],
            )
            .await
            .expect_err("write-ahead fails");
        assert!(error.contains("injected"), "{error}");
        assert_eq!(
            s.cancel("chat-t", &rid).await.unwrap(),
            cancel_response("cancelled", "confirmed", "unchanged")
        );
        assert_eq!(prompts(&f), 0);
        let _ = s.shutdown().await;

        // Builder chat whose first run was confirmed undispatched (write-ahead
        // not written): the run ID stays queryable and only replays, and a
        // new run ID in the same chat runs once, before and after a restart.
        for restart in [false, true] {
            let f = fixture("ok");
            pin(&f, false);
            let mut s = sessions_with(&f, true).await.expect("gate passes");
            let (first, next) = ("1".repeat(32), "2".repeat(32));
            inject_save_fault(&state_root(&f), "write_ahead", SaveFault::BeforeReplace);
            assert!(builder_start(&s, &first).await.is_err());
            if restart {
                let _ = s.shutdown().await;
                close(s).await;
                s = sessions_with(&f, true).await.expect("restart");
            }
            let answer = s.runtime(&first, "chat-t").await.unwrap();
            assert_eq!(answer["record"], "found", "{restart} {answer}");
            assert_eq!(answer["dispatch"]["status"], "none");
            let _ = builder_start(&s, &first).await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(prompts(&f), 0, "{restart}");
            builder_start(&s, &next)
                .await
                .expect("new run in the same chat");
            for _ in 0..100 {
                if prompts(&f) == 1 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!(prompts(&f), 1, "{restart}");
            // Two real session/new calls, two different native sessions.
            let created = sessions_created(&f);
            assert_eq!(created.len(), 2, "{restart} {created:?}");
            assert_ne!(created[0], created[1]);
            let _ = s.shutdown().await;
            close(s).await;
            // Both records still load, and each run ID returns to its own
            // session: replays only, no new prompt and no new session.
            let s = sessions_with(&f, true).await.expect("reload");
            assert_eq!(
                s.runtime(&first, "chat-t").await.unwrap()["dispatch"]["status"],
                "none"
            );
            assert_eq!(s.runtime(&next, "chat-t").await.unwrap()["record"], "found");
            assert_eq!(
                builder_start(&s, &first).await.unwrap()["thread_id"],
                created[0]
            );
            assert_eq!(
                builder_start(&s, &next).await.unwrap()["thread_id"],
                created[1]
            );
            assert_eq!((prompts(&f), sessions_created(&f).len()), (1, 2));
            let _ = s.shutdown().await;
            close(s).await;
            // A history that does not hold together is refused at load: the
            // undispatched run pointing at the session the chat now owns
            // through another chat, or a dispatched run on the old session.
            let path = state_root(&f).join("state.json");
            let good = fs::read_to_string(&path).unwrap();
            let mut moved: Value = serde_json::from_str(&good).unwrap();
            moved["threads"]["chat-x"] = json!(created[0]);
            fs::write(&path, moved.to_string()).unwrap();
            assert!(sessions_with(&f, true).await.is_err(), "{restart}");
            let mut sent: Value = serde_json::from_str(&good).unwrap();
            sent["runs"][&first]["dispatch"] = json!("observed");
            fs::write(&path, sent.to_string()).unwrap();
            assert!(sessions_with(&f, true).await.is_err(), "{restart}");
            fs::write(&path, &good).unwrap();
        }

        // The old adapter is not confirmed gone: a new run ID in that chat
        // does not start a second adapter.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let (first, next) = ("5".repeat(32), "6".repeat(32));
        inject_save_fault(&state_root(&f), "write_ahead", SaveFault::BeforeReplace);
        inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &first).await.is_err());
        assert_eq!(
            s.cancel("chat-t", &first).await.unwrap(),
            cancel_response("unknown", "unconfirmed", "unchanged")
        );
        let adapters = adapters_started(&f);
        assert!(builder_start(&s, &next).await.is_err());
        assert_eq!(adapters_started(&f), adapters);
        assert_eq!(prompts(&f), 0);
        let _ = s.shutdown().await;

        // The adapter is alive but stops reading stdin partway through the
        // first prompt frame. The write is bounded, Stop returns in bounded
        // time, cleanup is reported only because the process group is gone,
        // and effects stay unknown.
        let f = fixture("stdin-stall");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "7".repeat(32);
        let big = vec![b'a'; 1024 * 1024];
        let digest = format!("{:x}", sha2::Sha256::digest(&big));
        let part: crate::prompt_parts::PromptPart = serde_json::from_value(json!({
            "type":"text","name":"big.txt","mime_type":"text/plain",
            "data_base64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &big),
            "sha256":digest,"attachment_id":"a1","source_sha256":digest,"page_number":null
        }))
        .unwrap();
        builder_start_with(&s, &rid, vec![part])
            .await
            .expect("admitted");
        for _ in 0..100 {
            if f.adapter_dir.join("stall.log").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            f.adapter_dir.join("stall.log").exists(),
            "partial frame read"
        );
        let began = std::time::Instant::now();
        let stopped = s.cancel("chat-t", &rid).await.unwrap();
        assert!(
            began.elapsed() < std::time::Duration::from_secs(12),
            "{:?}",
            began.elapsed()
        );
        // The write failure ends the run while it still holds the Stop lock;
        // Stop then reports the run's own recorded process cleanup.
        assert_eq!(
            stopped,
            cancel_response("already_terminal", "confirmed", "unknown")
        );
        assert_eq!(s.poll(&rid, "chat-t").await.unwrap()["state"], "unknown");
        assert_eq!(
            s.runtime(&rid, "chat-t").await.unwrap()["dispatch"]["status"],
            "unknown"
        );
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), stopped);
        assert_eq!(prompts(&f), 0);
        let _ = s.shutdown().await;

        // Stop wins before the first prompt frame: nothing is sent, and the
        // run's own adapter process is confirmed gone.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "3".repeat(32);
        let (reached, resume) = pause_at("before_write_ahead", &rid);
        let starter = {
            let s = s.clone();
            let rid = rid.clone();
            tokio::spawn(async move { builder_start(&s, &rid).await })
        };
        reached.await.unwrap();
        let stopped = s.cancel("chat-t", &rid).await.unwrap();
        assert_eq!(stopped["cleanup"], "confirmed", "{stopped}");
        resume.send(()).unwrap();
        let _ = starter.await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(prompts(&f), 0);
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), stopped);
        let _ = s.shutdown().await;

        // Stop's own save fails: cancel and cleanup still run for the run ID,
        // the prompt was written so effects stay unknown, and a retried Stop
        // returns the same result instead of already_terminal.
        let f = fixture("prompt-no-answer");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "4".repeat(32);
        builder_start(&s, &rid).await.expect("started");
        for _ in 0..100 {
            if prompts(&f) == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(prompts(&f), 1);
        inject_save_fault(&state_root(&f), "stop", SaveFault::BeforeReplace);
        let stopped = s.cancel("chat-t", &rid).await.unwrap();
        assert_eq!(
            stopped,
            cancel_response("cancelled", "confirmed", "unknown")
        );
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), stopped);
        let persisted: Value =
            serde_json::from_slice(&std::fs::read(state_root(&f).join("state.json")).unwrap())
                .unwrap();
        assert_eq!(persisted["runs"][&rid]["process_cleanup"], "confirmed");
        assert_eq!(persisted["runs"][&rid]["cancel_result"], stopped);
        let original = s.poll(&rid, "chat-t").await.unwrap();
        assert_eq!(original["state"], "unknown");
        assert_eq!(original["error"], "OPENBOX_CANCELLED_EFFECTS_UNKNOWN");
        assert!(original["approval"].is_null());
        let _ = s.shutdown().await;

        // A history session is never handed to another chat: the adapter
        // returns chat-t's kept session ID for a new chat-u session, and it
        // is refused before anything is saved, so the journal still loads.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let (first, next, other) = ("8".repeat(32), "9".repeat(32), "a".repeat(32));
        inject_save_fault(&state_root(&f), "write_ahead", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &first).await.is_err());
        builder_start(&s, &next)
            .await
            .expect("fresh session for chat-t");
        wait_state(&s, "chat-t", &next, "completed").await;
        let created = sessions_created(&f);
        assert_eq!(created.len(), 2);
        fs::write(f.adapter_dir.join("fake-mode"), "reuse-first-session").unwrap();
        let error = builder_start_in(&s, "chat-u", &other, vec![])
            .await
            .expect_err("history session refused");
        assert!(error.contains("collision"), "{error}");
        assert_eq!(sessions_created(&f)[2], created[0]);
        let _ = s.shutdown().await;
        close(s).await;
        fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
        let s = sessions_with(&f, true).await.expect("journal still loads");
        assert_eq!(
            builder_start(&s, &first).await.unwrap()["thread_id"],
            created[0]
        );
        let _ = s.shutdown().await;

        // Warm continuation: round one completes, round two's own process
        // exit is never confirmed, round three (a warm rebind) starts no
        // second adapter. (A run that ends `unknown` keeps the chat busy at
        // admission already.)
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rounds = ["b".repeat(32), "c".repeat(32), "d".repeat(32)];
        builder_start(&s, &rounds[0]).await.expect("round one");
        assert_eq!(
            wait_state(&s, "chat-t", &rounds[0], "completed").await["state"],
            "completed"
        );
        for _ in 0..100 {
            if !s.generic_processes.lock().await.contains_key("chat-t") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Round two fails its write-ahead and its own process exit is not
        // confirmed: settled as failed (so the chat is not busy), but its
        // cleanup stays unconfirmed.
        inject_save_fault(&state_root(&f), "write_ahead", SaveFault::BeforeReplace);
        inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &rounds[1]).await.is_err());
        assert_eq!(
            s.cancel("chat-t", &rounds[1]).await.unwrap(),
            cancel_response("unknown", "unconfirmed", "unchanged")
        );
        let adapters = adapters_started(&f);
        // The Host's own startup adapter, then one per Builder round.
        assert_eq!(adapters, 3);
        let error = builder_start(&s, &rounds[2])
            .await
            .expect_err("round three refused");
        assert_eq!(error, RESTART_REQUIRED);
        assert_eq!(adapters_started(&f), adapters);
        assert_eq!(prompts(&f), 1);
        let _ = s.shutdown().await;

        // Stop cannot get the run's lock in time: it still fences the run's
        // question and approval, cleans up through the same single path and
        // records the result, so every retried Stop reads the same answer.
        let f = fixture("question");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "e".repeat(32);
        builder_start(&s, &rid).await.expect("started");
        let polled = wait_state(&s, "chat-t", &rid, "question").await;
        assert_eq!(polled["state"], "question", "{polled}");
        let (qid, revision) = (
            string(&polled["question"], "id").to_owned(),
            string(&polled["question"], "revision").to_owned(),
        );
        let lock = s
            .cancel_locks
            .lock()
            .unwrap()
            .entry(rid.clone())
            .or_default()
            .clone();
        let held = lock.lock_owned().await;
        let began = std::time::Instant::now();
        let stopped = s.cancel("chat-t", &rid).await.unwrap();
        let waited = began.elapsed();
        assert!(
            waited >= std::time::Duration::from_secs(6)
                && waited < std::time::Duration::from_secs(14),
            "{waited:?}"
        );
        assert_eq!(
            stopped,
            cancel_response("cancelled", "confirmed", "unknown")
        );
        let after = s.poll(&rid, "chat-t").await.unwrap();
        assert_eq!(after["state"], "unknown", "{after}");
        assert!(
            after["question"].is_null() && after["approval"].is_null(),
            "{after}"
        );
        assert!(
            s.question_respond(
                "chat-t",
                &rid,
                &qid,
                &revision,
                "accept",
                json!({"choice":"beta"})
            )
            .await
            .is_err()
        );
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), stopped);
        drop(held);
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), stopped);
        assert!(!f.adapter_dir.join("elicitation.log").exists());
        let _ = s.shutdown().await;

        // Two Stops truly concurrent: the first owns the cleanup and is held
        // before the process exits; the second, past its own lock deadline,
        // waits for that same result instead of answering already_terminal.
        let f = fixture("question");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "1a".repeat(16);
        builder_start(&s, &rid).await.expect("started");
        assert_eq!(
            wait_state(&s, "chat-t", &rid, "question").await["state"],
            "question"
        );
        let (reached, resume) = pause_at("stop_cleanup_owned", &rid);
        let first = {
            let s = s.clone();
            let rid = rid.clone();
            tokio::spawn(async move { s.cancel("chat-t", &rid).await })
        };
        reached.await.unwrap();
        let second = {
            let s = s.clone();
            let rid = rid.clone();
            tokio::spawn(async move { s.cancel("chat-t", &rid).await })
        };
        tokio::time::sleep(std::time::Duration::from_secs(7)).await;
        assert!(!second.is_finished(), "second Stop waits for the owner");
        resume.send(()).unwrap();
        let first = first.await.unwrap().unwrap();
        let second = second.await.unwrap().unwrap();
        assert_eq!(first, cancel_response("cancelled", "confirmed", "unknown"));
        assert_eq!(second, first);
        assert_eq!(s.cancel("chat-t", &rid).await.unwrap(), first);
        let _ = s.shutdown().await;

        // A second-round adapter fails in configuration before any run
        // record exists and its exit is not confirmed: the chat keeps that
        // cleanup owned, and the next run ID starts no adapter, also after a
        // restart.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rounds = ["2b".repeat(16), "2c".repeat(16), "2d".repeat(16)];
        builder_start(&s, &rounds[0]).await.expect("round one");
        wait_state(&s, "chat-t", &rounds[0], "completed").await;
        for _ in 0..100 {
            if !s.generic_processes.lock().await.contains_key("chat-t") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        fs::write(f.adapter_dir.join("fake-mode"), "mode-refused").unwrap();
        inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &rounds[1]).await.is_err());
        assert!(!s.state.lock().await.runs.contains_key(&rounds[1]));
        assert_eq!(
            s.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
            json!(rounds[1])
        );
        fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
        let adapters = adapters_started(&f);
        assert_eq!(
            builder_start(&s, &rounds[2])
                .await
                .expect_err("no third adapter"),
            RESTART_REQUIRED
        );
        assert_eq!(adapters_started(&f), adapters);
        let _ = s.shutdown().await;
        close(s).await;
        let s = sessions_with(&f, true).await.expect("restart");
        let adapters = adapters_started(&f);
        assert_eq!(
            builder_start(&s, &rounds[2])
                .await
                .expect_err("still no adapter"),
            RESTART_REQUIRED
        );
        // Only the restarted Host's own startup adapter was added.
        assert_eq!(adapters_started(&f), adapters);
        let _ = s.shutdown().await;

        // First start on an empty chat: no run record, the adapter is refused
        // in configuration and its exit is not confirmed. The ownership and
        // process group written before the adapter ran are what a reopened
        // journal reads, and the next run ID starts no adapter.
        let f = fixture("mode-refused");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "3e".repeat(16);
        inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &rid).await.is_err());
        assert!(SAVE_FAULTS.lock().unwrap().is_empty(), "both faults fired");
        let _ = s.shutdown().await;
        close(s).await;
        let journal: Value =
            serde_json::from_str(&fs::read_to_string(state_root(&f).join("state.json")).unwrap())
                .unwrap();
        assert!(journal["runs"].as_object().unwrap().is_empty(), "{journal}");
        assert!(journal["threads"].get("chat-t").is_none(), "{journal}");
        assert_eq!(journal["unconfirmed_exits"]["chat-t"]["run_id"], json!(rid));
        assert!(
            journal["unconfirmed_exits"]["chat-t"]["pgid"].is_u64(),
            "{journal}"
        );
        fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
        let s = sessions_with(&f, true).await.expect("reopen");
        assert_eq!(
            s.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
            json!(rid)
        );
        // H4: the refusal record answers found/refused, and the unconfirmed
        // adapter exit is reported next to it.
        let answer = s.runtime(&rid, "chat-t").await.unwrap();
        assert_eq!(answer["record"], "found");
        assert_eq!(answer["identity"]["status"], "refused");
        assert_eq!(answer["process"], json!({"cleanup":"unconfirmed"}));
        dump_h4("refused-cleanup-unconfirmed", &answer);
        let plain = s.runtime(&"3d".repeat(16), "chat-t").await.unwrap();
        assert_eq!(plain["record"], "not_found");
        assert!(plain.get("process").is_none());
        dump_h4("not-found", &plain);
        let _ = s.shutdown().await;
        close(s).await;

        // The process group write is refused, and so is the release that
        // follows the confirmed cleanup: the adapter is never exec'd and no
        // prompt is sent. What a reopened journal reads decides recovery.
        // Not written: only the claim with no group is durable. A claim with
        // no group is not proof that nothing ran, so it stays and blocks the
        // chat for the same and any new run ID, with no adapter started.
        // Replaced but not proven durable: the group is durable, the restart
        // confirms it gone and releases the claim, and the chat recovers.
        for (fault, rid, chat) in [
            (SaveFault::BeforeReplace, "3a".repeat(16), "chat-pgid-a"),
            (SaveFault::AfterReplace, "3b".repeat(16), "chat-pgid-b"),
        ] {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let adapters = adapters_started(&f);
            inject_save_fault(&state_root(&f), "spawn_pgid", fault);
            inject_save_fault(&state_root(&f), "state", SaveFault::BeforeReplace);
            assert!(builder_start_in(&s, chat, &rid, vec![]).await.is_err());
            assert!(SAVE_FAULTS.lock().unwrap().is_empty(), "both faults fired");
            assert_eq!(adapters_started(&f), adapters, "{fault:?}: no adapter ran");
            assert_eq!(prompts(&f), 0);
            let _ = s.shutdown().await;
            close(s).await;
            let journal: Value = serde_json::from_str(
                &fs::read_to_string(state_root(&f).join("state.json")).unwrap(),
            )
            .unwrap();
            let owner = &journal["unconfirmed_exits"][chat];
            assert_eq!(owner["run_id"], json!(rid), "{journal}");
            assert_eq!(
                owner["pgid"].is_null(),
                fault == SaveFault::BeforeReplace,
                "{journal}"
            );
            let s = sessions_with(&f, true).await.expect("reopen");
            let adapters = adapters_started(&f);
            if fault == SaveFault::BeforeReplace {
                assert!(s.state.lock().await.unconfirmed_exits[chat]["pgid"].is_null());
                for retry in [rid.clone(), "3f".repeat(16)] {
                    assert_eq!(
                        builder_start_in(&s, chat, &retry, vec![])
                            .await
                            .expect_err("null owner blocks"),
                        RESTART_REQUIRED
                    );
                }
                assert_eq!(adapters_started(&f), adapters, "no new spawn");
                assert_eq!(prompts(&f), 0, "no prompt");
                // A Stop that meets a same-run-ID retry of that claim, while
                // the retry is still pending, answers unknown/unconfirmed:
                // (1) after the slot snapshot, (2) queued for admission
                // behind another chat's start. The claim stays, a new run ID
                // is still refused, and no adapter starts for this chat.
                let stop_pending = |s: Arc<AcpSessions>, chat: String, rid: String| {
                    tokio::spawn(async move { s.cancel(&chat, &rid).await })
                };
                let (reached, resume) = pause_at("after_slot_snapshot", &rid);
                let retry = {
                    let (s, rid, chat) = (s.clone(), rid.clone(), chat.to_owned());
                    tokio::spawn(async move { builder_start_in(&s, &chat, &rid, vec![]).await })
                };
                reached.await.unwrap();
                let stop = stop_pending(s.clone(), chat.to_owned(), rid.clone());
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                resume.send(()).unwrap();
                assert!(retry.await.unwrap().is_err());
                assert_eq!(
                    stop.await.unwrap().unwrap(),
                    cancel_response("unknown", "unconfirmed", "unchanged"),
                    "after_slot_snapshot"
                );
                assert!(s.state.lock().await.unconfirmed_exits[chat]["pgid"].is_null());
                let adapters = adapters_started(&f);
                assert_eq!(
                    builder_start_in(&s, chat, &"3e".repeat(16), vec![])
                        .await
                        .expect_err("still blocked"),
                    RESTART_REQUIRED
                );
                assert_eq!(adapters_started(&f), adapters);
                // Control: a chat with no earlier ownership stopped at the
                // same point is a start that never happened.
                let ctrl = "4d".repeat(16);
                let (reached, resume) = pause_at("after_slot_snapshot", &ctrl);
                let fresh = {
                    let (s, ctrl) = (s.clone(), ctrl.clone());
                    tokio::spawn(
                        async move { builder_start_in(&s, "chat-ctrl", &ctrl, vec![]).await },
                    )
                };
                reached.await.unwrap();
                let stop = stop_pending(s.clone(), "chat-ctrl".into(), ctrl.clone());
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                resume.send(()).unwrap();
                assert!(fresh.await.unwrap().is_err());
                assert_eq!(
                    stop.await.unwrap().unwrap(),
                    cancel_response("cancelled", "not_applicable", "unchanged"),
                    "control"
                );
                assert!(
                    !s.state
                        .lock()
                        .await
                        .unconfirmed_exits
                        .contains_key("chat-ctrl")
                );
            } else {
                assert!(!s.state.lock().await.unconfirmed_exits.contains_key(chat));
                builder_start_in(&s, chat, &"3f".repeat(16), vec![])
                    .await
                    .expect("recovered after the group is confirmed gone");
                assert_eq!(adapters_started(&f), adapters + 1);
            }
            let _ = s.shutdown().await;
        }

        // A Stop that meets a same-run-ID retry of a null owner while the
        // retry is queued for admission: its own fixture, null owner and run
        // ID (never stopped before), read back by a restart.
        {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            inject_save_fault(&state_root(&f), "spawn_pgid", SaveFault::BeforeReplace);
            inject_save_fault(&state_root(&f), "state", SaveFault::BeforeReplace);
            assert!(
                builder_start_in(&s, "chat-pgid-q", &"47".repeat(16), vec![])
                    .await
                    .is_err()
            );
            assert!(SAVE_FAULTS.lock().unwrap().is_empty(), "both faults fired");
            let _ = s.shutdown().await;
            close(s).await;
            let s = sessions_with(&f, true).await.expect("reopen");
            let stop_pending = |s: Arc<AcpSessions>, chat: String, rid: String| {
                tokio::spawn(async move { s.cancel(&chat, &rid).await })
            };
            let adapters = adapters_started(&f);
            // Queued: its own null owner and run ID, never stopped before,
            // so the retry really registers and waits for admission
            // behind another chat's start that holds it.
            let (qchat, qrid) = ("chat-pgid-q", "47".repeat(16));
            assert!(s.state.lock().await.unconfirmed_exits[qchat]["pgid"].is_null());
            let hold = "4c".repeat(16);
            let (held, release) = pause_at("after_slot_snapshot", &hold);
            let holder = {
                let (s, hold) = (s.clone(), hold.clone());
                tokio::spawn(async move { builder_start_in(&s, "chat-hold", &hold, vec![]).await })
            };
            held.await.unwrap();
            let retry = {
                let (s, qrid) = (s.clone(), qrid.clone());
                tokio::spawn(async move { builder_start_in(&s, qchat, &qrid, vec![]).await })
            };
            let mut queued = false;
            for _ in 0..200 {
                if s.starts.queued(&qrid) {
                    queued = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(queued, "the retry is queued for admission");
            let stop = stop_pending(s.clone(), qchat.to_owned(), qrid.clone());
            assert_eq!(
                retry.await.unwrap().expect_err("stopped while queued"),
                CANCELLED_BEFORE_DISPATCH
            );
            // The queued start recorded the registry's own result for a
            // start that never ran; the Stop answer reads the journal.
            assert_eq!(
                s.starts.result(&qrid, qchat),
                Some(cancel_response("cancelled", "not_applicable", "unchanged"))
            );
            assert_eq!(
                stop.await.unwrap().unwrap(),
                cancel_response("unknown", "unconfirmed", "unchanged"),
                "queued"
            );
            // Admission is shared: let the holder finish before the next start.
            release.send(()).unwrap();
            let _ = holder.await.unwrap();
            assert!(s.state.lock().await.unconfirmed_exits[qchat]["pgid"].is_null());
            assert_eq!(
                builder_start_in(&s, qchat, &"48".repeat(16), vec![])
                    .await
                    .expect_err("still blocked"),
                RESTART_REQUIRED
            );
            // Only the holder's adapter started; none for the null owner.
            assert_eq!(adapters_started(&f), adapters + 1);
            let _ = s.shutdown().await;
        }

        // The Host goes away once the process group is durable and before
        // initialize finished (the start is dropped there). The reopened
        // journal names the group; once that group is confirmed gone, the
        // claim is released and the chat recovers with one new adapter.
        {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let rid = "4a".repeat(16);
            let (reached, _resume) = pause_at("after_spawn_pgid", &rid);
            let task = {
                let (s, rid) = (s.clone(), rid.clone());
                tokio::spawn(async move { builder_start_in(&s, "chat-init", &rid, vec![]).await })
            };
            reached.await.unwrap();
            let pgid = s.state.lock().await.unconfirmed_exits["chat-init"]["pgid"]
                .as_u64()
                .expect("group recorded") as u32;
            task.abort();
            let _ = task.await;
            let _ = s.shutdown().await;
            close(s).await;
            let journal: Value = serde_json::from_str(
                &fs::read_to_string(state_root(&f).join("state.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(
                journal["unconfirmed_exits"]["chat-init"]["pgid"],
                json!(pgid),
                "{journal}"
            );
            assert!(
                process_group_gone(pgid).await,
                "dropped start left its group"
            );
            let s = sessions_with(&f, true).await.expect("reopen");
            assert!(
                !s.state
                    .lock()
                    .await
                    .unconfirmed_exits
                    .contains_key("chat-init")
            );
            let adapters = adapters_started(&f);
            builder_start_in(&s, "chat-init", &"4b".repeat(16), vec![])
                .await
                .expect("recovers after the group is confirmed gone");
            assert_eq!(adapters_started(&f), adapters + 1);
            let _ = s.shutdown().await;
        }

        // A start that fails on a journal write after spawning (no run and
        // no refusal record) with its adapter exit unconfirmed: H4 answers
        // not_found with process.cleanup unconfirmed. It does not say the
        // adapter started or that a prompt was sent (none was).
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let rid = "3c".repeat(16);
        inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
        inject_save_fault(&state_root(&f), "state", SaveFault::BeforeReplace);
        assert!(builder_start(&s, &rid).await.is_err());
        assert!(SAVE_FAULTS.lock().unwrap().is_empty(), "both faults fired");
        let _ = s.shutdown().await;
        close(s).await;
        let s = sessions_with(&f, true).await.expect("reopen");
        let answer = s.runtime(&rid, "chat-t").await.unwrap();
        assert_eq!(answer["record"], "not_found");
        assert!(answer.get("identity").is_none() && answer.get("dispatch").is_none());
        assert_eq!(answer["process"], json!({"cleanup":"unconfirmed"}));
        assert_eq!(prompts(&f), 0);
        dump_h4("not-found-cleanup-unconfirmed", &answer);
        // Only the adapter ownership binds this run ID (no run, no refusal):
        // another chat can neither start nor stop it, and the original chat
        // still reads and stops it as unconfirmed.
        let adapters = adapters_started(&f);
        assert_eq!(
            builder_start_in(&s, "chat-x", &rid, vec![])
                .await
                .expect_err("another chat cannot take the run ID"),
            "run identity conflict"
        );
        assert!(s.cancel("chat-x", &rid).await.is_err());
        assert_eq!(adapters_started(&f), adapters);
        assert_eq!(
            s.runtime(&rid, "chat-t").await.unwrap()["process"]["cleanup"],
            "unconfirmed"
        );
        assert_eq!(
            s.cancel("chat-t", &rid).await.unwrap(),
            cancel_response("unknown", "unconfirmed", "unchanged")
        );
        assert_eq!(
            s.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
            json!(rid)
        );
        let adapters = adapters_started(&f);
        assert_eq!(
            builder_start(&s, &"3f".repeat(16))
                .await
                .expect_err("no second adapter"),
            RESTART_REQUIRED
        );
        assert_eq!(adapters_started(&f), adapters);
        let _ = s.shutdown().await;

        // The claim itself cannot be written: nothing is spawned, and nothing
        // of it is left for the next Host start to read.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions_with(&f, true).await.expect("gate passes");
        let adapters = adapters_started(&f);
        // Not written, or replaced without a confirmed sync: either way no
        // adapter starts, and the claim is taken back on a confirmed write.
        for fault in [SaveFault::BeforeReplace, SaveFault::AfterReplace] {
            inject_save_fault(&state_root(&f), "spawn_claim", fault);
            assert!(builder_start(&s, &"4e".repeat(16)).await.is_err());
            assert_eq!(adapters_started(&f), adapters, "{fault:?}");
            assert!(s.state.lock().await.unconfirmed_exits.is_empty());
            let journal: Value = serde_json::from_str(
                &fs::read_to_string(state_root(&f).join("state.json")).unwrap(),
            )
            .unwrap();
            assert!(
                journal["unconfirmed_exits"]
                    .as_object()
                    .is_none_or(|o| o.is_empty()),
                "{fault:?} {journal}"
            );
        }
        // A normal Builder run releases its ownership once its exit is confirmed.
        let rid = "4f".repeat(16);
        builder_start(&s, &rid).await.expect("started");
        wait_state(&s, "chat-t", &rid, "completed").await;
        for _ in 0..100 {
            if s.state.lock().await.unconfirmed_exits.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(s.state.lock().await.unconfirmed_exits.is_empty());
        let _ = s.shutdown().await;

        // A Builder run settled unknown by ACP Closed, stopped before its task has
        // cleaned up its adapter (slot and ownership still held): the Stop
        // answers unconfirmed, never not_applicable. The task's own cleanup
        // then confirms the exit, releases the ownership, and a later Stop
        // reports the recorded cleanup.
        {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let rid = "4e".repeat(16);
            let (reached, resume) = pause_at("task_before_cleanup", &rid);
            builder_start(&s, &rid).await.expect("started");
            reached.await.unwrap();
            // The adapter goes away while the task waits before its cleanup:
            // ACP Closed settles the run unknown, slot and ownership still held.
            let pgid = s.state.lock().await.unconfirmed_exits["chat-t"]["pgid"]
                .as_u64()
                .expect("group recorded") as i32;
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
            let mut state = String::new();
            for _ in 0..200 {
                state = string(&s.state.lock().await.runs[&rid], "state").to_owned();
                if state == "unknown" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert_eq!(state, "unknown");
            assert!(
                s.state.lock().await.runs[&rid]
                    .get("process_cleanup")
                    .is_none()
            );
            assert!(s.generic_processes.lock().await.contains_key("chat-t"));
            assert!(owns_unconfirmed_exit(
                &*s.state.lock().await,
                &rid,
                "chat-t"
            ));
            assert_eq!(
                s.cancel("chat-t", &rid).await.unwrap(),
                cancel_response("already_terminal", "unconfirmed", "unknown")
            );
            assert!(s.generic_processes.lock().await.contains_key("chat-t"));
            assert!(owns_unconfirmed_exit(
                &*s.state.lock().await,
                &rid,
                "chat-t"
            ));
            resume.send(()).unwrap();
            for _ in 0..100 {
                if !s.generic_processes.lock().await.contains_key("chat-t")
                    && s.state.lock().await.unconfirmed_exits.is_empty()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert!(!s.generic_processes.lock().await.contains_key("chat-t"));
            assert!(s.state.lock().await.unconfirmed_exits.is_empty());
            assert_eq!(
                s.state.lock().await.runs[&rid]["process_cleanup"],
                "confirmed"
            );
            assert_eq!(
                s.cancel("chat-t", &rid).await.unwrap(),
                cancel_response("already_terminal", "confirmed", "unknown")
            );
            let _ = s.shutdown().await;
        }

        // Run A still holds the chat's slot when run B takes its snapshot; A
        // exits before B is admitted, so B spawns and owns the slot. B then
        // fails in configuration: it is cleaned up by its own ownership and
        // releases its claim only on a confirmed exit.
        for unconfirmed in [false, true] {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let (a, b, c) = ("5a".repeat(16), "5b".repeat(16), "5c".repeat(16));
            let (a_reached, a_resume) = pause_at("task_before_cleanup", &a);
            builder_start(&s, &a).await.expect("run A");
            a_reached.await.unwrap();
            assert!(s.generic_processes.lock().await.contains_key("chat-t"));
            let (b_reached, b_resume) = pause_at("after_slot_snapshot", &b);
            let run_b = {
                let s = s.clone();
                let b = b.clone();
                tokio::spawn(async move { builder_start(&s, &b).await })
            };
            b_reached.await.unwrap();
            a_resume.send(()).unwrap();
            for _ in 0..100 {
                if !s.generic_processes.lock().await.contains_key("chat-t")
                    && s.state.lock().await.runs[&a]["state"] == "completed"
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            fs::write(f.adapter_dir.join("fake-mode"), "mode-refused").unwrap();
            if unconfirmed {
                inject_save_fault(&state_root(&f), "cleanup", SaveFault::BeforeReplace);
            }
            b_resume.send(()).unwrap();
            assert!(run_b.await.unwrap().is_err());
            assert!(!s.generic_processes.lock().await.contains_key("chat-t"));
            let owner = s
                .state
                .lock()
                .await
                .unconfirmed_exits
                .get("chat-t")
                .cloned();
            if !unconfirmed {
                assert!(owner.is_none(), "{owner:?}");
                let _ = s.shutdown().await;
                continue;
            }
            assert_eq!(owner.unwrap()["run_id"], json!(b));
            let _ = s.shutdown().await;
            close(s).await;
            fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
            let s = sessions_with(&f, true).await.expect("restart");
            let adapters = adapters_started(&f);
            assert_eq!(
                builder_start(&s, &c).await.expect_err("still owned by B"),
                RESTART_REQUIRED
            );
            assert_eq!(adapters_started(&f), adapters);
            let _ = s.shutdown().await;
        }

        // B fails in configuration and sees its own slot; before its cleanup
        // runs, Host shutdown takes that slot and is still waiting for the
        // process to exit. B must not report confirmed or release its
        // ownership; the shutdown path releases it once it confirms.
        for reopen_while_exiting in [true, false] {
            let f = fixture("mode-refused");
            pin(&f, false);
            let s = sessions_with(&f, true).await.expect("gate passes");
            let (b, c) = ("6b".repeat(16), "6c".repeat(16));
            let (b_reached, b_resume) = pause_at("after_had_slot", &b);
            let (taken, finish) = pause_at("cleanup_slot_taken", &b);
            let run_b = {
                let s = s.clone();
                let b = b.clone();
                tokio::spawn(async move { builder_start(&s, &b).await })
            };
            b_reached.await.unwrap();
            let closing = {
                let s = s.clone();
                tokio::spawn(async move { s.shutdown().await })
            };
            taken.await.unwrap();
            b_resume.send(()).unwrap();
            assert!(run_b.await.unwrap().is_err());
            assert!(!s.state.lock().await.runs.contains_key(&b));
            assert_eq!(
                s.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
                json!(b)
            );
            // Asked by its own run ID, B is still being cleaned up, unlike a
            // run that never started.
            assert_eq!(
                s.runtime(&b, "chat-t").await.unwrap()["process"]["cleanup"],
                "unconfirmed"
            );
            assert_eq!(
                s.cancel("chat-t", &b).await.unwrap()["cleanup"],
                "unconfirmed"
            );
            assert_eq!(
                s.cancel("chat-t", &"6d".repeat(16)).await.unwrap()["cleanup"],
                "not_applicable"
            );
            fs::write(f.adapter_dir.join("fake-mode"), "ok").unwrap();
            if reopen_while_exiting {
                // A Host restarted on this journal now (the profile is still
                // locked by this one, so its journal is read in a copy) still
                // finds B's ownership, B's process group being alive, and
                // starts no adapter.
                let g = fixture("ok");
                pin(&g, false);
                let other = sessions_with(&g, true).await.expect("second host");
                let _ = other.shutdown().await;
                close(other).await;
                fs::copy(
                    state_root(&f).join("state.json"),
                    state_root(&g).join("state.json"),
                )
                .unwrap();
                let other = sessions_with(&g, true).await.expect("restart on journal");
                assert_eq!(
                    other.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
                    json!(b)
                );
                let answer = other.runtime(&b, "chat-t").await.unwrap();
                assert_eq!(answer["identity"]["status"], "refused");
                assert_eq!(answer["process"], json!({"cleanup":"unconfirmed"}));
                // Another chat can neither read nor claim B's ownership; the
                // original chat still reads unknown/unconfirmed.
                assert!(other.runtime(&b, "chat-x").await.unwrap()["process"].is_null());
                let refused = builder_start_in(&other, "chat-x", &b, vec![])
                    .await
                    .expect_err("another chat cannot start B's run ID");
                assert_eq!(refused, "run identity conflict");
                assert!(other.cancel("chat-x", &b).await.is_err());
                assert_eq!(
                    other.cancel("chat-t", &b).await.unwrap(),
                    cancel_response("unknown", "unconfirmed", "unchanged")
                );
                assert_eq!(
                    other.state.lock().await.unconfirmed_exits["chat-t"]["run_id"],
                    json!(b)
                );
                assert_eq!(
                    other.runtime(&b, "chat-t").await.unwrap()["process"]["cleanup"],
                    "unconfirmed"
                );
                let adapters = adapters_started(&g);
                assert_eq!(
                    builder_start(&other, &c)
                        .await
                        .expect_err("still owned by B"),
                    RESTART_REQUIRED
                );
                assert_eq!(adapters_started(&g), adapters);
                let _ = other.shutdown().await;
                close(other).await;
                // A journal whose ownership conflicts is refused at load: the
                // same run ID owned in two chats, or bound to another chat
                // by a refusal record.
                let path = state_root(&g).join("state.json");
                let good = fs::read_to_string(&path).unwrap();
                let mut twice: Value = serde_json::from_str(&good).unwrap();
                twice["unconfirmed_exits"]["chat-x"] = twice["unconfirmed_exits"]["chat-t"].clone();
                fs::write(&path, twice.to_string()).unwrap();
                let refused = sessions_with(&g, true)
                    .await
                    .err()
                    .expect("refused at load");
                assert_ne!(
                    refused, "state already locked",
                    "refused by the journal, not the lock"
                );
                let mut moved: Value = serde_json::from_str(&good).unwrap();
                moved["runtime_refusals"][&b]["chat_id"] = json!("chat-x");
                fs::write(&path, moved.to_string()).unwrap();
                let refused = sessions_with(&g, true)
                    .await
                    .err()
                    .expect("refused at load");
                assert_ne!(
                    refused, "state already locked",
                    "refused by the journal, not the lock"
                );
                fs::write(&path, &good).unwrap();
                let other = sessions_with(&g, true)
                    .await
                    .expect("consistent journal loads");
                let _ = other.shutdown().await;
            }
            finish.send(()).unwrap();
            closing.await.unwrap().expect("shutdown confirms the exit");
            assert!(s.state.lock().await.unconfirmed_exits.is_empty());
            close(s).await;
            if !reopen_while_exiting {
                // Once the exit was confirmed, a restarted Host may start one.
                let s = sessions_with(&f, true).await.expect("restart");
                assert!(s.state.lock().await.unconfirmed_exits.is_empty());
                let adapters = adapters_started(&f);
                builder_start(&s, &c)
                    .await
                    .expect("new run after confirmed exit");
                assert_eq!(adapters_started(&f), adapters + 1);
                let _ = s.shutdown().await;
            }
        }

        // Correlated receipt arrives and its save fails. Not written: stays
        // unknown here and after a restart. Replaced but not synced: observed
        // here and after a restart, also when the next save (the run's
        // completion) never lands, which is the state a crash right after
        // the receipt leaves behind.
        for (fault, complete_fault, rid, expect) in [
            (SaveFault::BeforeReplace, None, "5".repeat(32), "unknown"),
            (SaveFault::AfterReplace, None, "6".repeat(32), "observed"),
            (
                SaveFault::AfterReplace,
                Some(SaveFault::BeforeReplace),
                "7".repeat(32),
                "observed",
            ),
        ] {
            let f = fixture("ok");
            pin(&f, false);
            let s = sessions(&f).await.expect("gate passes");
            inject_save_fault(&state_root(&f), "dispatch", fault);
            if let Some(second) = complete_fault {
                inject_save_fault(&state_root(&f), "complete", second);
            }
            start(&s, &rid).await.expect("started");
            for _ in 0..100 {
                if s.poll(&rid, "chat-1").await.unwrap()["state"] == "completed" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!(prompts(&f), 1);
            assert_eq!(
                s.runtime(&rid, "chat-1").await.unwrap()["dispatch"]["status"],
                expect,
                "{fault:?}"
            );
            let _ = s.shutdown().await;
            close(s).await;
            let s = sessions(&f).await.expect("restart");
            let after = s.runtime(&rid, "chat-1").await.unwrap();
            assert_eq!(
                after["dispatch"]["status"], expect,
                "{fault:?} restart {after}"
            );
            assert_eq!(after["record"], "found");
            // The run ID stays owned: a retry replays and never dispatches.
            let _ = start(&s, &rid).await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(prompts(&f), 1, "{fault:?}");
            let _ = s.shutdown().await;
        }

        // Positive control and dispatch evidence.
        let f = fixture("ok");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let rid = "5".repeat(32);
        start(&s, &rid).await.expect("started");
        let mut answer = Value::Null;
        for _ in 0..100 {
            answer = s.runtime(&rid, "chat-1").await.unwrap();
            if answer["dispatch"]["status"] == "observed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(answer["identity"]["status"], "verified", "{answer}");
        assert_eq!(answer["dispatch"]["status"], "observed", "{answer}");
        assert_eq!(
            answer["identity"]["host"]["contract"],
            "openbox.offline.capabilities.v1"
        );
        // H4 reports the mode the adapter read back for this run.
        assert_eq!(
            answer["identity"]["effective"]["mode"], "default",
            "{answer}"
        );
        assert_eq!(prompts(&f), 1);
        let _ = s.shutdown().await;

        // Written to the adapter but never answered: dispatch stays unknown.
        let f = fixture("prompt-no-answer");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let rid = "6".repeat(32);
        start(&s, &rid).await.expect("started");
        for _ in 0..100 {
            if prompts(&f) == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(prompts(&f), 1);
        let answer = s.runtime(&rid, "chat-1").await.unwrap();
        assert_eq!(answer["identity"]["status"], "verified");
        assert_eq!(answer["dispatch"]["status"], "unknown", "{answer}");
        let _ = s.shutdown().await;

        // O5 (fixture, positive): a canonical Claude question reaches the
        // user on the original run, the answer goes back to the adapter's
        // own elicitation request, and permission stays a separate flow.
        let f = fixture("question");
        pin(&f, false);
        let s = sessions(&f).await.expect("gate passes");
        let init = fs::read_to_string(f.adapter_dir.join("init.log")).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(init.lines().next().unwrap()).unwrap()["elicitation"],
            json!({"form":{}})
        );
        assert!(s.supports_questions());
        let rid = "7".repeat(32);
        start(&s, &rid).await.expect("started");
        let mut polled = Value::Null;
        for _ in 0..100 {
            polled = s.poll(&rid, "chat-1").await.unwrap();
            if polled["state"] == "question" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(polled["state"], "question", "{polled}");
        let question = polled["question"].clone();
        let (qid, revision) = (string(&question, "id"), string(&question, "revision"));
        assert_eq!(question["tool_call_id"], "toolu_fixture_question");
        assert_eq!(question["fields"][0]["key"], "choice");
        // Another chat cannot answer this run's question.
        assert!(
            s.question_respond(
                "chat-2",
                &rid,
                qid,
                revision,
                "accept",
                json!({"choice":"beta"})
            )
            .await
            .is_err()
        );
        s.question_respond(
            "chat-1",
            &rid,
            qid,
            revision,
            "accept",
            json!({"choice":"beta"}),
        )
        .await
        .expect("answer delivered");
        let mut answered = String::new();
        let mut permission = String::new();
        for _ in 0..100 {
            answered =
                fs::read_to_string(f.adapter_dir.join("elicitation.log")).unwrap_or_default();
            permission =
                fs::read_to_string(f.adapter_dir.join("permission.log")).unwrap_or_default();
            if !answered.is_empty() && !permission.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let answered: Value = serde_json::from_str(answered.trim()).unwrap();
        assert_eq!(answered["id"], "q-1");
        assert_eq!(
            answered["result"],
            json!({"action":"accept","content":{"choice":"beta"}})
        );
        // The permission request is answered by the permission flow, never
        // through the question channel or with the question's answer.
        let permission: Value = serde_json::from_str(permission.trim()).unwrap();
        // An unproposed tool's permission is cancelled by that flow.
        assert_eq!(permission["id"], "p-1");
        assert_eq!(
            permission["result"],
            json!({"outcome":{"outcome":"cancelled"}})
        );
        assert_eq!(prompts(&f), 1);
        let _ = s.shutdown().await;
        // Every injected save fault was reached by its entry point.
        assert!(SAVE_FAULTS.lock().unwrap().is_empty());
        assert!(TEST_PAUSES.lock().unwrap().is_empty());
        // Processes a cleanup fault took out of their slot: the test shuts
        // each one down itself and confirms its process group is gone.
        let orphans: Vec<_> = TEST_ORPHANS.lock().unwrap().drain(..).collect();
        assert!(!orphans.is_empty());
        for process in orphans {
            process.shutdown().await.expect("orphan process group gone");
        }
        *TEST_PINS.lock().unwrap() = None;
    }
}
