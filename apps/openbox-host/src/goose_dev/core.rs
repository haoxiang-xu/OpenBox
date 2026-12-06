//! Shared invocation core (BC-050, SEQ-046).
//!
//! Every entry (the Goose gateway, a direct call, later the Flow executor or a
//! listener) creates one `openbox.invocation.v1` record:
//!
//! admit -> policy -> (approval wait, bounded) -> intent written -> dispatch
//!       -> outcome written once -> reply to the caller still waiting, or `late`.
//!
//! Every transition is appended to a JSON-lines journal and synced before the
//! next step, so the intent is durable before a worker sees the call. On the next
//! start `recover` turns every record without an outcome into `unknown`; nothing
//! is re-dispatched.

use super::canon::{random_id, value_sha256};
use super::worker::{Worker, WorkerOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Notify, oneshot, watch};

pub const SCHEMA: &str = "openbox.invocation.v1";
pub const MAX_ARGUMENT_BYTES: usize = 65536;

fn now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", d.as_secs(), d.subsec_millis())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caller {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorInfo {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub approval_id: String,
    pub arguments_sha256: String,
    pub requested_at: String,
    pub expires_at: String,
    pub decision: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    pub intent_written_at: String,
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub status: String,
    pub error: Option<ErrorInfo>,
    pub result_sha256: Option<String>,
    pub recorded_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub schema: String,
    pub invocation_id: String,
    pub caller: Caller,
    pub binding_id: String,
    pub binding_generation: u64,
    pub binding_rev: String,
    pub env_rev: String,
    pub policy_rev: String,
    pub tool: String,
    pub environment_id: String,
    pub arguments_sha256: String,
    pub goose_call_id: String,
    pub policy: String,
    pub approval: Option<Approval>,
    pub dispatch: Option<Dispatch>,
    pub outcome: Option<Outcome>,
    pub late: bool,
    pub admitted_at: String,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub revision: String,
    pub needs_approval: HashSet<String>,
    pub deny: HashSet<String>,
}

impl Policy {
    fn decide(&self, tool: &str) -> &'static str {
        if self.deny.contains(tool) {
            "deny"
        } else if self.needs_approval.contains(tool) {
            "needs_approval"
        } else {
            "allow"
        }
    }
}

pub struct CoreConfig {
    pub binding_id: String,
    pub generation: u64,
    pub binding_rev: String,
    pub approval_ttl: Duration,
    /// How long a cancelled call waits for the worker's own outcome before the
    /// caller is answered `cancelled` and the outcome is left to arrive `late`.
    pub cancel_grace: Duration,
    pub journal: PathBuf,
}

pub struct Route {
    pub worker: Arc<Worker>,
    pub descriptor: Value,
}

/// What the caller that is still waiting receives.
#[derive(Debug, Clone, PartialEq)]
pub struct CallReply {
    pub invocation_id: String,
    pub status: String,
    pub result: Option<Value>,
    pub error: Option<ErrorInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Respond {
    pub binding_id: String,
    pub binding_generation: u64,
    pub invocation_id: String,
    pub approval_id: String,
    pub arguments_sha256: String,
    pub decision: Decision,
}

/// Typed refusals of `respond`. None of them changes any record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RespondRefusal {
    Foreign,
    Stale,
    Unknown,
    AlreadyDecided,
    Expired,
    ArgumentsMismatch,
    PolicyChanged,
}

impl RespondRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Foreign => "approval_foreign",
            Self::Stale => "approval_stale_generation",
            Self::Unknown => "approval_unknown",
            Self::AlreadyDecided => "approval_already_decided",
            Self::Expired => "approval_expired",
            Self::ArgumentsMismatch => "approval_arguments_mismatch",
            Self::PolicyChanged => "approval_policy_changed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitRefusal {
    UnknownTool,
    InvalidArguments,
    Closed,
}

enum Wake {
    Decided(Decision),
    Cancelled,
    CallerGone,
}

struct Waiting {
    invocation_id: String,
    tx: Option<oneshot::Sender<Wake>>,
    expires: std::time::Instant,
}

#[derive(Default)]
struct State {
    order: Vec<String>,
    records: HashMap<String, Record>,
    approvals: HashMap<String, Waiting>,
    cancels: HashMap<String, Arc<Notify>>,
    /// Frozen arguments, kept so an approval UI can show exactly what the
    /// digest in the record covers. Not journaled (they may be large).
    arguments: HashMap<String, Value>,
    /// Cancellation latch: invocations whose cancel was accepted. Checked under
    /// the same lock that writes dispatch intent, so an accepted cancel and
    /// dispatch admission are linearized.
    cancelled: HashSet<String>,
    closed: bool,
}

pub struct Core {
    cfg: CoreConfig,
    policy: Mutex<Policy>,
    routes: HashMap<String, Route>,
    state: Mutex<State>,
    journal: Mutex<std::fs::File>,
    changes: watch::Sender<u64>,
    /// Test hook: hold every call between the approval and the pre-dispatch
    /// caller check, so a test can close the caller inside that window.
    #[cfg(test)]
    pub(crate) hold_before_dispatch: std::sync::Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

fn journal_append(file: &Mutex<std::fs::File>, record: &Record) {
    let mut line = serde_json::to_vec(record).expect("serializable");
    line.push(b'\n');
    let mut f = file.lock().expect("journal");
    // A journal write failure must not be hidden: the record would not be durable.
    f.write_all(&line).expect("journal write");
    f.sync_data().expect("journal sync");
}

/// Read the last snapshot of every invocation in a journal.
pub fn read_journal(path: &Path) -> Vec<Record> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![];
    };
    let mut order = vec![];
    let mut last: HashMap<String, Record> = HashMap::new();
    for l in text.lines() {
        if let Ok(r) = serde_json::from_str::<Record>(l) {
            if !last.contains_key(&r.invocation_id) {
                order.push(r.invocation_id.clone());
            }
            last.insert(r.invocation_id.clone(), r);
        }
    }
    order
        .into_iter()
        .filter_map(|id| last.remove(&id))
        .collect()
}

/// Next start: every record without an outcome becomes `unknown` (the worker
/// that held it is gone with its generation). Returns the records changed.
/// Nothing is re-dispatched.
pub fn recover(path: &Path) -> std::io::Result<Vec<Record>> {
    let mut changed = vec![];
    let file = Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?,
    );
    for mut r in read_journal(path) {
        if r.outcome.is_none() {
            r.outcome = Some(Outcome {
                status: "unknown".into(),
                error: Some(ErrorInfo {
                    code: "unavailable".into(),
                    message: "host restarted before an outcome was recorded".into(),
                }),
                result_sha256: None,
                recorded_at: now(),
            });
            if let Some(a) = r.approval.as_mut()
                && a.decision == "pending"
            {
                a.decision = "cancelled".into();
                a.decided_at = Some(now());
            }
            journal_append(&file, &r);
            changed.push(r);
        }
    }
    Ok(changed)
}

impl Core {
    pub fn new(
        cfg: CoreConfig,
        policy: Policy,
        routes: HashMap<String, Route>,
    ) -> std::io::Result<Arc<Self>> {
        let journal = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&cfg.journal)?;
        let (changes, _) = watch::channel(0);
        Ok(Arc::new(Self {
            cfg,
            policy: Mutex::new(policy),
            routes,
            state: Mutex::new(State::default()),
            journal: Mutex::new(journal),
            changes,
            #[cfg(test)]
            hold_before_dispatch: std::sync::Mutex::new(None),
        }))
    }

    pub fn binding_id(&self) -> &str {
        &self.cfg.binding_id
    }
    pub fn generation(&self) -> u64 {
        self.cfg.generation
    }
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn tools(&self) -> Vec<Value> {
        let mut v: Vec<Value> = self.routes.values().map(|r| r.descriptor.clone()).collect();
        v.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        v
    }

    /// (environment ID, tool name) for every routed tool.
    pub fn tool_environments(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self
            .routes
            .iter()
            .map(|(n, r)| (r.worker.environment_id.clone(), n.clone()))
            .collect();
        v.sort();
        v
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.routes.contains_key(name)
    }

    fn bump(&self) {
        self.changes.send_modify(|v| *v += 1);
    }

    fn update<F: FnOnce(&mut Record)>(&self, id: &str, f: F) -> Option<Record> {
        let snapshot = {
            let mut s = self.state.lock().expect("state");
            let r = s.records.get_mut(id)?;
            f(r);
            r.clone()
        };
        journal_append(&self.journal, &snapshot);
        self.bump();
        Some(snapshot)
    }

    pub fn records(&self) -> Vec<Record> {
        let s = self.state.lock().expect("state");
        s.order
            .iter()
            .filter_map(|id| s.records.get(id).cloned())
            .collect()
    }

    pub fn arguments(&self, id: &str) -> Option<Value> {
        self.state.lock().expect("state").arguments.get(id).cloned()
    }

    pub fn record(&self, id: &str) -> Option<Record> {
        self.state.lock().expect("state").records.get(id).cloned()
    }

    /// Open approval interactions, oldest first.
    pub fn pending_approvals(&self) -> Vec<Record> {
        self.records()
            .into_iter()
            .filter(|r| r.approval.as_ref().is_some_and(|a| a.decision == "pending"))
            .collect()
    }

    /// Admit and start one call. The call runs in its own task, so a caller that
    /// stops waiting does not stop the invocation; its outcome is then `late`.
    pub fn call(
        self: &Arc<Self>,
        caller: Caller,
        tool: &str,
        arguments: Value,
        goose_call_id: Option<String>,
    ) -> Result<(String, oneshot::Receiver<CallReply>), AdmitRefusal> {
        let route = self.routes.get(tool).ok_or(AdmitRefusal::UnknownTool)?;
        if !arguments.is_object() || arguments.to_string().len() > MAX_ARGUMENT_BYTES {
            return Err(AdmitRefusal::InvalidArguments);
        }
        let invocation_id = random_id().map_err(|_| AdmitRefusal::Closed)?;
        let (policy_rev, decision) = {
            let p = self.policy.lock().expect("policy");
            (p.revision.clone(), p.decide(tool))
        };
        let record = Record {
            schema: SCHEMA.into(),
            invocation_id: invocation_id.clone(),
            caller,
            binding_id: self.cfg.binding_id.clone(),
            binding_generation: self.cfg.generation,
            binding_rev: self.cfg.binding_rev.clone(),
            env_rev: route.worker.env_rev.clone(),
            policy_rev,
            tool: tool.into(),
            environment_id: route.worker.environment_id.clone(),
            arguments_sha256: value_sha256(&arguments),
            goose_call_id: goose_call_id.unwrap_or_else(|| "unknown".into()),
            policy: decision.into(),
            approval: None,
            dispatch: None,
            outcome: None,
            late: false,
            admitted_at: now(),
        };
        {
            let mut s = self.state.lock().expect("state");
            if s.closed {
                return Err(AdmitRefusal::Closed);
            }
            s.order.push(invocation_id.clone());
            s.records.insert(invocation_id.clone(), record.clone());
            s.arguments.insert(invocation_id.clone(), arguments.clone());
            s.cancels
                .insert(invocation_id.clone(), Arc::new(Notify::new()));
        }
        journal_append(&self.journal, &record);
        self.bump();
        let (tx, rx) = oneshot::channel();
        let me = self.clone();
        let id = invocation_id.clone();
        tokio::spawn(async move { me.run(id, arguments, tx).await });
        Ok((invocation_id, rx))
    }

    /// Write dispatch intent unless a cancel or close was accepted first. An
    /// invocation that needed approval is admitted only with an approved
    /// decision on its record.
    fn admit_dispatch(&self, id: &str) -> Result<Record, ErrorInfo> {
        let cancelled = |message: &str| ErrorInfo {
            code: "cancelled".into(),
            message: message.into(),
        };
        let snapshot = {
            let mut s = self.state.lock().expect("state");
            if s.closed {
                return Err(cancelled("binding closed before dispatch"));
            }
            if s.cancelled.contains(id) {
                return Err(cancelled("cancelled before dispatch"));
            }
            let r = s.records.get_mut(id).expect("admitted");
            if r.policy == "needs_approval"
                && r.approval.as_ref().is_none_or(|a| a.decision != "approved")
            {
                return Err(ErrorInfo {
                    code: "denied".into(),
                    message: "no approved decision at dispatch".into(),
                });
            }
            r.dispatch = Some(Dispatch {
                intent_written_at: now(),
                sent: false,
            });
            r.clone()
        };
        journal_append(&self.journal, &snapshot);
        self.bump();
        Ok(snapshot)
    }

    fn finish(
        &self,
        id: &str,
        status: &str,
        error: Option<ErrorInfo>,
        result: Option<&Value>,
        late: bool,
    ) -> Record {
        let digest = result.map(value_sha256);
        let snap = self
            .update(id, |r| {
                if r.outcome.is_none() {
                    r.outcome = Some(Outcome {
                        status: status.into(),
                        error: error.clone(),
                        result_sha256: digest.clone(),
                        recorded_at: now(),
                    });
                    r.late = late;
                }
            })
            .expect("record exists");
        {
            let mut s = self.state.lock().expect("state");
            s.cancels.remove(id);
            s.cancelled.remove(id);
        }
        snap
    }

    fn reply_or_late(
        &self,
        id: &str,
        tx: oneshot::Sender<CallReply>,
        status: &str,
        result: Option<Value>,
        error: Option<ErrorInfo>,
    ) {
        let reply = CallReply {
            invocation_id: id.into(),
            status: status.into(),
            result: result.clone(),
            error: error.clone(),
        };
        // `late` means "dispatched, and the caller stopped waiting". A call that
        // never reached a worker is never late (S0 §4.2).
        let dispatched = self.record(id).is_some_and(|r| r.dispatch.is_some());
        let late = dispatched && tx.is_closed();
        self.finish(id, status, error, result.as_ref(), late);
        if !late {
            let _ = tx.send(reply);
        }
    }

    async fn run(
        self: Arc<Self>,
        id: String,
        arguments: Value,
        mut tx: oneshot::Sender<CallReply>,
    ) {
        let record = self.record(&id).expect("admitted");
        let cancel = self
            .state
            .lock()
            .expect("state")
            .cancels
            .get(&id)
            .cloned()
            .expect("cancel handle");
        if record.policy == "deny" {
            let e = ErrorInfo {
                code: "denied".into(),
                message: "denied by policy".into(),
            };
            return self.reply_or_late(&id, tx, "denied", None, Some(e));
        }
        if record.policy == "needs_approval" {
            match self.wait_approval(&id, &record, &cancel, &mut tx).await {
                Ok(()) => {}
                Err((status, e)) => return self.reply_or_late(&id, tx, status, None, Some(e)),
            }
        }
        // An approval is never reused across a policy revision.
        let current = self.policy.lock().expect("policy").revision.clone();
        if current != record.policy_rev {
            let e = ErrorInfo {
                code: "denied".into(),
                message: "policy revision changed before dispatch".into(),
            };
            return self.reply_or_late(&id, tx, "denied", None, Some(e));
        }
        #[cfg(test)]
        {
            let hook = self.hold_before_dispatch.lock().expect("hook").clone();
            if let Some((reached, release)) = hook {
                reached.notify_one();
                release.notified().await;
            }
        }
        // A caller that stopped waiting before dispatch gets nothing dispatched:
        // a retry by that caller must not produce a second effect.
        if tx.is_closed() {
            let e = ErrorInfo {
                code: "cancelled".into(),
                message: "caller stopped waiting before dispatch".into(),
            };
            return self.reply_or_late(&id, tx, "cancelled", None, Some(e));
        }
        let route = self.routes.get(&record.tool).expect("route");
        // Dispatch admission: under one lock, refuse if a cancel or close was
        // already accepted, else write the durable intent. The worker invoke is
        // built from this admitted snapshot, so it carries the decided approval.
        let admitted = match self.admit_dispatch(&id) {
            Ok(r) => r,
            Err(e) => return self.reply_or_late(&id, tx, "cancelled", None, Some(e)),
        };
        let rx = route
            .worker
            .invoke(json!({
                "invocation_id": id,
                "caller": admitted.caller,
                "binding_rev": admitted.binding_rev,
                "env_rev": admitted.env_rev,
                "policy_rev": admitted.policy_rev,
                "approval_ref": admitted.approval.as_ref().map(|a| a.approval_id.clone()),
                "tool": admitted.tool,
                "arguments": arguments,
                "artifact_refs": [],
                "deadline_ms": 300_000,
            }))
            .await;
        self.update(&id, |r| {
            if let Some(d) = r.dispatch.as_mut() {
                d.sent = true;
            }
        });
        tokio::pin!(rx);
        let outcome = tokio::select! {
            o = &mut rx => o.ok(),
            () = cancel.notified() => {
                route.worker.cancel(&id).await;
                match tokio::time::timeout(self.cfg.cancel_grace, &mut rx).await {
                    Ok(o) => o.ok(),
                    Err(_) => {
                        // Answer the caller now; the worker's outcome is recorded when
                        // it arrives, as `late`.
                        let _ = tx.send(CallReply {
                            invocation_id: id.clone(),
                            status: "cancelled".into(),
                            result: None,
                            error: Some(ErrorInfo { code: "cancelled".into(), message: "cancel requested; outcome pending".into() }),
                        });
                        let o = rx.await.ok();
                        let (status, result, error) = worker_outcome(o);
                        self.finish(&id, &status, error, result.as_ref(), true);
                        return;
                    }
                }
            }
        };
        let (status, result, error) = worker_outcome(outcome);
        self.reply_or_late(&id, tx, &status, result, error);
    }

    async fn wait_approval(
        &self,
        id: &str,
        record: &Record,
        cancel: &Notify,
        caller: &mut oneshot::Sender<CallReply>,
    ) -> Result<(), (&'static str, ErrorInfo)> {
        let approval_id = random_id().map_err(|_| {
            (
                "failed",
                ErrorInfo {
                    code: "internal".into(),
                    message: "randomness unavailable".into(),
                },
            )
        })?;
        let ttl = self.cfg.approval_ttl;
        let (wtx, wrx) = oneshot::channel();
        {
            let mut s = self.state.lock().expect("state");
            s.approvals.insert(
                approval_id.clone(),
                Waiting {
                    invocation_id: id.into(),
                    tx: Some(wtx),
                    expires: std::time::Instant::now() + ttl,
                },
            );
        }
        let expires_at = {
            let d = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                + ttl;
            format!("{}.{:03}", d.as_secs(), d.subsec_millis())
        };
        self.update(id, |r| {
            r.approval = Some(Approval {
                approval_id: approval_id.clone(),
                arguments_sha256: record.arguments_sha256.clone(),
                requested_at: now(),
                expires_at,
                decision: "pending".into(),
                decided_at: None,
            })
        });
        let wake = tokio::select! {
            w = wrx => w.ok(),
            () = tokio::time::sleep(ttl) => None,
            () = cancel.notified() => Some(Wake::Cancelled),
            // The caller (e.g. Goose's MCP request) went away: the approval is
            // cancelled and nothing is dispatched.
            () = caller.closed() => Some(Wake::CallerGone),
        };
        self.state
            .lock()
            .expect("state")
            .approvals
            .remove(&approval_id);
        let (decision, result) = match wake {
            Some(Wake::Decided(Decision::Approve)) => ("approved", Ok(())),
            Some(Wake::Decided(Decision::Deny)) => (
                "denied",
                Err((
                    "denied",
                    ErrorInfo {
                        code: "denied".into(),
                        message: "denied by the user".into(),
                    },
                )),
            ),
            Some(Wake::CallerGone) => (
                "cancelled",
                Err((
                    "cancelled",
                    ErrorInfo {
                        code: "cancelled".into(),
                        message: "caller stopped waiting before dispatch".into(),
                    },
                )),
            ),
            Some(Wake::Cancelled) => (
                "cancelled",
                Err((
                    "cancelled",
                    ErrorInfo {
                        code: "cancelled".into(),
                        message: "cancelled while waiting for approval".into(),
                    },
                )),
            ),
            None => (
                "expired",
                Err((
                    "denied",
                    ErrorInfo {
                        code: "denied".into(),
                        message: "approval expired".into(),
                    },
                )),
            ),
        };
        self.update(id, |r| {
            if let Some(a) = r.approval.as_mut() {
                a.decision = decision.into();
                a.decided_at = Some(now());
            }
        });
        result
    }

    /// The user's decision, bound to binding, generation, invocation, approval and
    /// the arguments digest the user saw.
    pub fn respond(&self, req: &Respond) -> Result<(), RespondRefusal> {
        if req.binding_id != self.cfg.binding_id {
            return Err(RespondRefusal::Foreign);
        }
        if req.binding_generation != self.cfg.generation {
            return Err(RespondRefusal::Stale);
        }
        let policy_rev = self.policy.lock().expect("policy").revision.clone();
        let mut s = self.state.lock().expect("state");
        let record = s
            .records
            .get(&req.invocation_id)
            .cloned()
            .ok_or(RespondRefusal::Unknown)?;
        let approval = record.approval.as_ref().ok_or(RespondRefusal::Unknown)?;
        if approval.approval_id != req.approval_id {
            return Err(RespondRefusal::Foreign);
        }
        if approval.decision != "pending" {
            return Err(if approval.decision == "expired" {
                RespondRefusal::Expired
            } else {
                RespondRefusal::AlreadyDecided
            });
        }
        if approval.arguments_sha256 != req.arguments_sha256 {
            return Err(RespondRefusal::ArgumentsMismatch);
        }
        if record.policy_rev != policy_rev {
            return Err(RespondRefusal::PolicyChanged);
        }
        let waiting = s
            .approvals
            .get_mut(&req.approval_id)
            .ok_or(RespondRefusal::AlreadyDecided)?;
        if waiting.invocation_id != req.invocation_id {
            return Err(RespondRefusal::Foreign);
        }
        if std::time::Instant::now() >= waiting.expires {
            return Err(RespondRefusal::Expired);
        }
        let tx = waiting.tx.take().ok_or(RespondRefusal::AlreadyDecided)?;
        tx.send(Wake::Decided(req.decision))
            .map_err(|_| RespondRefusal::AlreadyDecided)
    }

    /// Stop one invocation: stops a pending approval, or signals the worker and
    /// waits for its outcome (bounded). "Cancel requested" is not "stopped".
    pub fn cancel(&self, invocation_id: &str) -> bool {
        let n = {
            let mut s = self.state.lock().expect("state");
            let n = s.cancels.get(invocation_id).cloned();
            if n.is_some() {
                s.cancelled.insert(invocation_id.to_owned());
            }
            n
        };
        match n {
            Some(n) => {
                n.notify_one();
                true
            }
            None => false,
        }
    }

    /// Stop admission and cancel every open invocation (PuPu Stop, binding end).
    pub fn close(&self) {
        let all: Vec<Arc<Notify>> = {
            let mut s = self.state.lock().expect("state");
            s.closed = true;
            s.cancels.values().cloned().collect()
        };
        for n in all {
            n.notify_one();
        }
    }

    /// A new policy revision invalidates every open approval (they are cancelled,
    /// never carried over).
    pub fn set_policy(&self, policy: Policy) {
        *self.policy.lock().expect("policy") = policy;
        let open: Vec<String> = self
            .state
            .lock()
            .expect("state")
            .approvals
            .values()
            .map(|w| w.invocation_id.clone())
            .collect();
        for id in open {
            self.cancel(&id);
        }
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "binding_id": self.cfg.binding_id,
            "binding_generation": self.cfg.generation,
            "policy_rev": self.policy.lock().expect("policy").revision,
            "invocations": self.records(),
        })
    }
}

fn worker_outcome(o: Option<WorkerOutcome>) -> (String, Option<Value>, Option<ErrorInfo>) {
    let lost = |message: String| {
        (
            "unknown".to_owned(),
            None,
            Some(ErrorInfo {
                code: "unavailable".into(),
                message,
            }),
        )
    };
    match o {
        Some(WorkerOutcome::Outcome(v)) => {
            let status = match v["status"].as_str() {
                Some(s @ ("completed" | "failed" | "cancelled")) => s.to_owned(),
                _ => return lost("worker sent an invalid outcome".into()),
            };
            let error = v["error"].as_object().map(|e| ErrorInfo {
                code: e
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("internal")
                    .into(),
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
            });
            let result = (status == "completed").then(|| v["result"].clone());
            (status, result, error)
        }
        Some(WorkerOutcome::Lost(m)) => lost(m),
        None => lost("worker channel closed".into()),
    }
}
