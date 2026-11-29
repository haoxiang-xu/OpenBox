//! In-memory admission and settlement for native OpenBox tool effects.
//!
//! The host authenticates callers and approvers and validates capability
//! arguments before submission. It serializes changes to this state, then hands
//! each dispatch permit directly to its supervised driver. Driver I/O and
//! cancellation take place outside this state machine.

pub mod sha256;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Actor {
    Caller(String),
    Observer(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ObserverPhase {
    BeforeModel,
    AfterModel,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObserverFrame {
    pub run_id: String,
    pub generation: u64,
    pub revision: u64,
    pub phase: ObserverPhase,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Callable {
        actor: String,
        /// An authenticated caller's call namespace, such as a model turn.
        scope: String,
        call_id: String,
    },
    Observer {
        actor: String,
        frame: ObserverFrame,
        proposal_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    pub capability: String,
    pub resource: String,
    pub arguments: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Allow,
    Ask,
}

/// Effective grants produced by the trusted host. Missing grants default to deny.
#[derive(Default)]
pub struct Policy {
    grants: BTreeMap<Actor, BTreeMap<String, BTreeMap<String, Permission>>>,
    approvers: BTreeSet<String>,
}

impl Policy {
    pub fn with_grant(
        mut self,
        actor: Actor,
        capability: impl Into<String>,
        resource: impl Into<String>,
        permission: Permission,
    ) -> Self {
        self.grants
            .entry(actor)
            .or_default()
            .entry(capability.into())
            .or_default()
            .insert(resource.into(), permission);
        self
    }

    pub fn with_approver(mut self, actor: impl Into<String>) -> Self {
        self.approvers.insert(actor.into());
        self
    }

    fn permission(&self, source: &Source, intent: &Intent) -> Option<Permission> {
        let actor = match source {
            Source::Callable { actor, .. } => Actor::Caller(actor.clone()),
            Source::Observer { actor, .. } => Actor::Observer(actor.clone()),
        };
        self.grants
            .get(&actor)?
            .get(intent.capability.as_str())?
            .get(intent.resource.as_str())
            .copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct InvocationId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectReceipt {
    Applied(Vec<u8>),
    /// The driver confirmed failure. A lost or ambiguous result is Unknown.
    Failed,
    /// The driver confirmed that the effect did not occur.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Failed,
    Denied,
    Invalidated,
    Cancelled,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    AwaitingApproval,
    Ready,
    Running,
    CancelRequested,
    Settled(Outcome),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionError {
    InvalidInput,
    Unauthorized,
    InteractionUnavailable,
    StaleObserver,
    StalePolicy,
    Conflict,
    InvalidState,
    NotFound,
    IdExhausted,
}

pub struct Invocation {
    source: Source,
    intent: Intent,
    state: State,
    invalidation: Option<ExecutionError>,
    receipt: Option<EffectReceipt>,
}

impl Invocation {
    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn receipt(&self) -> Option<&EffectReceipt> {
        self.receipt.as_ref()
    }

    fn require_state(&self, required: State) -> Result<(), ExecutionError> {
        if let Some(reason) = self.invalidation {
            return Err(reason);
        }
        if self.state != required {
            return Err(ExecutionError::InvalidState);
        }
        Ok(())
    }

    fn invalidate_pending(&mut self, reason: ExecutionError) {
        if matches!(self.state, State::AwaitingApproval | State::Ready) {
            self.state = State::Settled(Outcome::Invalidated);
            self.invalidation = Some(reason);
        }
    }
}

/// One dispatch claim. The driver uses this identity when reporting an effect.
/// A claim made before cancellation is treated as possibly dispatched.
#[must_use]
pub struct DispatchPermit {
    id: InvocationId,
    intent: Intent,
}

impl std::fmt::Debug for DispatchPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DispatchPermit")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl DispatchPermit {
    pub fn intent(&self) -> &Intent {
        &self.intent
    }
}

static NEXT_INVOCATION: AtomicU64 = AtomicU64::new(1);

struct ObservationWindow {
    frame: ObserverFrame,
    open: bool,
}

/// An ephemeral execution owner. Instances retain their invocation and
/// deduplication records for their lifetime. The host bounds that lifetime.
pub struct Execution {
    policy: Policy,
    frames: BTreeMap<String, ObservationWindow>,
    invocations: BTreeMap<InvocationId, Invocation>,
    by_source: BTreeMap<Source, InvocationId>,
}

impl Execution {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            frames: BTreeMap::new(),
            invocations: BTreeMap::new(),
            by_source: BTreeMap::new(),
        }
    }

    pub fn replace_policy(&mut self, policy: Policy) {
        self.policy = policy;
        for invocation in self.invocations.values_mut() {
            invocation.invalidate_pending(ExecutionError::StalePolicy);
        }
    }

    /// The runtime publishes the current frame before passing it to observers.
    pub fn publish_frame(&mut self, frame: ObserverFrame) -> Result<(), ExecutionError> {
        if frame.run_id.is_empty() {
            return Err(ExecutionError::InvalidInput);
        }
        if let Some(previous) = self.frames.get(&frame.run_id) {
            if previous.open && previous.frame == frame {
                return Ok(());
            }
            if (frame.generation, frame.revision)
                <= (previous.frame.generation, previous.frame.revision)
            {
                return Err(ExecutionError::StaleObserver);
            }
        }
        self.invalidate_observer_invocations(&frame.run_id);
        self.frames.insert(
            frame.run_id.clone(),
            ObservationWindow { frame, open: true },
        );
        Ok(())
    }

    /// Close an observation window even when there is no subsequent phase.
    pub fn close_frame(&mut self, frame: &ObserverFrame) -> Result<(), ExecutionError> {
        let window = self
            .frames
            .get_mut(&frame.run_id)
            .ok_or(ExecutionError::StaleObserver)?;
        if &window.frame != frame {
            return Err(ExecutionError::StaleObserver);
        }
        window.open = false;
        self.invalidate_observer_invocations(&frame.run_id);
        Ok(())
    }

    fn invalidate_observer_invocations(&mut self, run_id: &str) {
        for invocation in self.invocations.values_mut() {
            if matches!(&invocation.source, Source::Observer { frame, .. }
                if frame.run_id == run_id)
            {
                invocation.invalidate_pending(ExecutionError::StaleObserver);
            }
        }
    }

    pub fn submit(
        &mut self,
        source: Source,
        intent: Intent,
        can_interact: bool,
    ) -> Result<InvocationId, ExecutionError> {
        let valid_source = match &source {
            Source::Callable {
                actor,
                scope,
                call_id,
            } => !actor.is_empty() && !scope.is_empty() && !call_id.is_empty(),
            Source::Observer {
                actor,
                frame,
                proposal_id,
            } => {
                if !self
                    .frames
                    .get(&frame.run_id)
                    .is_some_and(|window| window.open && &window.frame == frame)
                {
                    return Err(ExecutionError::StaleObserver);
                }
                !actor.is_empty() && !proposal_id.is_empty()
            }
        };
        if !valid_source || intent.capability.is_empty() || intent.resource.is_empty() {
            return Err(ExecutionError::InvalidInput);
        }
        if let Some(id) = self.by_source.get(&source) {
            return if self.invocations[id].intent == intent {
                Ok(*id)
            } else {
                Err(ExecutionError::Conflict)
            };
        }
        let state = match self.policy.permission(&source, &intent) {
            Some(Permission::Allow) => State::Ready,
            Some(Permission::Ask) if can_interact => State::AwaitingApproval,
            Some(Permission::Ask) => return Err(ExecutionError::InteractionUnavailable),
            None => return Err(ExecutionError::Unauthorized),
        };
        let id = NEXT_INVOCATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map(InvocationId)
            .map_err(|_| ExecutionError::IdExhausted)?;
        self.by_source.insert(source.clone(), id);
        self.invocations.insert(
            id,
            Invocation {
                source,
                intent,
                state,
                invalidation: None,
                receipt: None,
            },
        );
        Ok(id)
    }

    pub fn get(&self, id: InvocationId) -> Option<&Invocation> {
        self.invocations.get(&id)
    }

    pub fn respond(
        &mut self,
        id: InvocationId,
        approver: &str,
        decision: ApprovalDecision,
    ) -> Result<(), ExecutionError> {
        let invocation = self
            .invocations
            .get_mut(&id)
            .ok_or(ExecutionError::NotFound)?;
        invocation.require_state(State::AwaitingApproval)?;
        if !self.policy.approvers.contains(approver) {
            return Err(ExecutionError::Unauthorized);
        }
        invocation.state = match decision {
            ApprovalDecision::Allow => State::Ready,
            ApprovalDecision::Deny => State::Settled(Outcome::Denied),
        };
        Ok(())
    }

    pub fn claim_dispatch(&mut self, id: InvocationId) -> Result<DispatchPermit, ExecutionError> {
        let invocation = self.invocation_mut(id)?;
        invocation.require_state(State::Ready)?;
        invocation.state = State::Running;
        Ok(DispatchPermit {
            id,
            intent: invocation.intent.clone(),
        })
    }

    pub fn cancel(&mut self, id: InvocationId) -> Result<State, ExecutionError> {
        let invocation = self.invocation_mut(id)?;
        invocation.state = match invocation.state {
            State::AwaitingApproval | State::Ready => State::Settled(Outcome::Cancelled),
            State::Running => State::CancelRequested,
            state => state,
        };
        Ok(invocation.state)
    }

    pub fn mark_unknown(&mut self, permit: &DispatchPermit) -> Result<(), ExecutionError> {
        let invocation = self.invocation_mut(permit.id)?;
        match invocation.state {
            State::Running | State::CancelRequested => {
                invocation.state = State::Settled(Outcome::Unknown);
                Ok(())
            }
            State::Settled(Outcome::Unknown) => Ok(()),
            _ => Err(ExecutionError::InvalidState),
        }
    }

    pub fn record_receipt(
        &mut self,
        permit: &DispatchPermit,
        receipt: EffectReceipt,
    ) -> Result<(), ExecutionError> {
        let invocation = self.invocation_mut(permit.id)?;
        if let Some(previous) = &invocation.receipt {
            return if previous == &receipt {
                Ok(())
            } else {
                Err(ExecutionError::Conflict)
            };
        }
        let outcome = match invocation.state {
            State::Running => match receipt {
                EffectReceipt::Applied(_) => Outcome::Completed,
                EffectReceipt::Failed => Outcome::Failed,
                EffectReceipt::Stopped => Outcome::Cancelled,
            },
            State::CancelRequested => Outcome::Cancelled,
            State::Settled(Outcome::Unknown) => Outcome::Unknown,
            _ => return Err(ExecutionError::InvalidState),
        };
        invocation.receipt = Some(receipt);
        invocation.state = State::Settled(outcome);
        Ok(())
    }

    fn invocation_mut(&mut self, id: InvocationId) -> Result<&mut Invocation, ExecutionError> {
        self.invocations
            .get_mut(&id)
            .ok_or(ExecutionError::NotFound)
    }
}
