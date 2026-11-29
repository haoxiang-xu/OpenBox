use openbox_execution::{
    Actor, ApprovalDecision, EffectReceipt, Execution, ExecutionError, Intent, ObserverFrame,
    ObserverPhase, Outcome, Permission, Policy, Source, State,
};

fn caller() -> Actor {
    Actor::Caller("session-owner".into())
}

fn observer() -> Actor {
    Actor::Observer("on-change".into())
}

fn policy(permission: Permission) -> Policy {
    Policy::default()
        .with_grant(caller(), "reverse_bytes", "doc", permission)
        .with_grant(observer(), "reverse_bytes", "doc", permission)
        .with_approver("reviewer")
}

fn call(call_id: &str) -> Source {
    Source::Callable {
        actor: "session-owner".into(),
        scope: "provider-turn-1".into(),
        call_id: call_id.into(),
    }
}

fn frame(revision: u64, phase: ObserverPhase) -> ObserverFrame {
    ObserverFrame {
        run_id: "run-a".into(),
        generation: 1,
        revision,
        phase,
    }
}

fn proposal(frame: ObserverFrame) -> Source {
    Source::Observer {
        actor: "on-change".into(),
        frame,
        proposal_id: "proposal-a".into(),
    }
}

fn intent(bytes: &[u8]) -> Intent {
    Intent {
        capability: "reverse_bytes".into(),
        resource: "doc".into(),
        arguments: bytes.to_vec(),
    }
}

fn deterministic_effect(bytes: &[u8]) -> EffectReceipt {
    // A real deterministic transformation at the driver seam, with no model or I/O.
    EffectReceipt::Applied(bytes.iter().rev().copied().collect())
}

#[test]
fn callable_and_observer_share_approval_and_receipt_but_keep_their_sources() {
    let mut execution = Execution::new(policy(Permission::Ask));
    let frame = frame(1, ObserverPhase::BeforeModel);
    execution.publish_frame(frame.clone()).unwrap();

    for source in [call("tool-call-42"), proposal(frame)] {
        let id = execution
            .submit(source.clone(), intent(b"abc"), true)
            .unwrap();
        assert_eq!(execution.get(id).unwrap().state(), State::AwaitingApproval);
        assert_eq!(
            execution.claim_dispatch(id).unwrap_err(),
            ExecutionError::InvalidState
        );
        execution
            .respond(id, "reviewer", ApprovalDecision::Allow)
            .unwrap();
        let permit = execution.claim_dispatch(id).unwrap();
        let receipt = deterministic_effect(&permit.intent().arguments);
        execution.record_receipt(&permit, receipt.clone()).unwrap();

        let settled = execution.get(id).unwrap();
        assert_eq!(settled.source(), &source);
        assert_eq!(settled.state(), State::Settled(Outcome::Completed));
        assert_eq!(settled.receipt(), Some(&receipt));
    }
}

#[test]
fn denial_and_headless_submission_cannot_dispatch() {
    let mut execution = Execution::new(policy(Permission::Ask));
    assert_eq!(
        execution.submit(call("headless"), intent(b"abc"), false),
        Err(ExecutionError::InteractionUnavailable),
    );
    let id = execution
        .submit(call("interactive"), intent(b"abc"), true)
        .unwrap();
    assert_eq!(
        execution.respond(id, "session-owner", ApprovalDecision::Allow),
        Err(ExecutionError::Unauthorized),
    );
    execution
        .respond(id, "reviewer", ApprovalDecision::Deny)
        .unwrap();
    assert_eq!(
        execution.claim_dispatch(id).unwrap_err(),
        ExecutionError::InvalidState
    );
    assert_eq!(
        execution.get(id).unwrap().state(),
        State::Settled(Outcome::Denied)
    );
    assert!(execution.get(id).unwrap().receipt().is_none());
}

#[test]
fn repeated_call_cannot_change_its_frozen_intent_or_claim_again() {
    let mut execution = Execution::new(policy(Permission::Allow));
    let id = execution
        .submit(call("same"), intent(b"abc"), true)
        .unwrap();
    assert_eq!(execution.submit(call("same"), intent(b"abc"), true), Ok(id));
    assert_eq!(
        execution.submit(call("same"), intent(b"other"), true),
        Err(ExecutionError::Conflict),
    );
    let permit = execution.claim_dispatch(id).unwrap();
    assert_eq!(permit.intent(), &intent(b"abc"));
    assert_eq!(
        execution.claim_dispatch(id).unwrap_err(),
        ExecutionError::InvalidState
    );
    let receipt = deterministic_effect(b"abc");
    execution.record_receipt(&permit, receipt.clone()).unwrap();
    execution.record_receipt(&permit, receipt).unwrap();
    assert_eq!(
        execution.record_receipt(&permit, EffectReceipt::Failed),
        Err(ExecutionError::Conflict),
    );
}

#[test]
fn observer_snapshot_must_still_match_at_admission_and_dispatch() {
    let mut execution = Execution::new(policy(Permission::Allow));
    let original = frame(1, ObserverPhase::BeforeModel);
    execution.publish_frame(original.clone()).unwrap();
    assert_eq!(
        execution.submit(
            proposal(frame(1, ObserverPhase::AfterModel)),
            intent(b"abc"),
            true
        ),
        Err(ExecutionError::StaleObserver),
    );
    let id = execution
        .submit(proposal(original.clone()), intent(b"abc"), true)
        .unwrap();
    execution
        .publish_frame(frame(2, ObserverPhase::AfterModel))
        .unwrap();
    assert_eq!(
        execution.claim_dispatch(id).unwrap_err(),
        ExecutionError::StaleObserver
    );
    assert_eq!(
        execution.get(id).unwrap().state(),
        State::Settled(Outcome::Invalidated)
    );
    assert_eq!(
        execution.publish_frame(original),
        Err(ExecutionError::StaleObserver)
    );
}

#[test]
fn closing_the_observation_window_disables_queued_and_late_proposals() {
    let mut execution = Execution::new(policy(Permission::Ask));
    let current = frame(1, ObserverPhase::BeforeModel);
    execution.publish_frame(current.clone()).unwrap();
    let source = proposal(current.clone());
    let id = execution.submit(source, intent(b"abc"), true).unwrap();
    execution.close_frame(&current).unwrap();

    assert_eq!(
        execution.respond(id, "reviewer", ApprovalDecision::Allow),
        Err(ExecutionError::StaleObserver),
    );
    assert_eq!(
        execution.publish_frame(current.clone()),
        Err(ExecutionError::StaleObserver)
    );
    let late_source = Source::Observer {
        actor: "on-change".into(),
        frame: current,
        proposal_id: "late".into(),
    };
    assert_eq!(
        execution.submit(late_source, intent(b"xyz"), true),
        Err(ExecutionError::StaleObserver),
    );
}

#[test]
fn policy_changes_invalidate_pending_and_approved_calls() {
    let mut execution = Execution::new(policy(Permission::Ask));
    let waiting = execution
        .submit(call("waiting"), intent(b"abc"), true)
        .unwrap();
    let ready = execution
        .submit(call("ready"), intent(b"xyz"), true)
        .unwrap();
    execution
        .respond(ready, "reviewer", ApprovalDecision::Allow)
        .unwrap();
    execution.replace_policy(Policy::default());

    assert_eq!(
        execution.respond(waiting, "reviewer", ApprovalDecision::Allow),
        Err(ExecutionError::StalePolicy),
    );
    assert_eq!(
        execution.claim_dispatch(ready).unwrap_err(),
        ExecutionError::StalePolicy
    );
    assert_eq!(
        execution.get(waiting).unwrap().state(),
        State::Settled(Outcome::Invalidated)
    );
    assert_eq!(
        execution.get(ready).unwrap().state(),
        State::Settled(Outcome::Invalidated)
    );
    assert_eq!(
        execution.submit(call("new"), intent(b"abc"), true),
        Err(ExecutionError::Unauthorized)
    );
}

#[test]
fn cancellation_after_dispatch_preserves_receipt_and_never_returns_to_ready() {
    let mut execution = Execution::new(policy(Permission::Allow));
    let queued = execution
        .submit(call("queued"), intent(b"abc"), true)
        .unwrap();
    assert_eq!(
        execution.cancel(queued),
        Ok(State::Settled(Outcome::Cancelled))
    );
    assert_eq!(
        execution.claim_dispatch(queued).unwrap_err(),
        ExecutionError::InvalidState
    );

    let running = execution
        .submit(call("running"), intent(b"abc"), true)
        .unwrap();
    let permit = execution.claim_dispatch(running).unwrap();
    assert_eq!(execution.cancel(running), Ok(State::CancelRequested));
    let receipt = deterministic_effect(b"abc");
    execution.record_receipt(&permit, receipt.clone()).unwrap();
    let settled = execution.get(running).unwrap();
    assert_eq!(settled.state(), State::Settled(Outcome::Cancelled));
    assert_eq!(settled.receipt(), Some(&receipt));
}

#[test]
fn late_receipt_reconciles_an_unknown_without_restarting_or_rewriting_its_outcome() {
    let mut execution = Execution::new(policy(Permission::Allow));
    let id = execution
        .submit(call("unknown"), intent(b"abc"), true)
        .unwrap();
    let permit = execution.claim_dispatch(id).unwrap();
    assert_eq!(
        Execution::new(policy(Permission::Allow)).record_receipt(&permit, EffectReceipt::Failed),
        Err(ExecutionError::NotFound),
    );

    execution.mark_unknown(&permit).unwrap();
    assert_eq!(
        execution.get(id).unwrap().state(),
        State::Settled(Outcome::Unknown)
    );
    assert_eq!(
        execution.submit(call("unknown"), intent(b"abc"), true),
        Ok(id)
    );
    assert_eq!(
        execution.claim_dispatch(id).unwrap_err(),
        ExecutionError::InvalidState
    );
    let receipt = deterministic_effect(b"abc");
    execution.record_receipt(&permit, receipt.clone()).unwrap();
    let settled = execution.get(id).unwrap();
    assert_eq!(settled.state(), State::Settled(Outcome::Unknown));
    assert_eq!(settled.receipt(), Some(&receipt));
}
