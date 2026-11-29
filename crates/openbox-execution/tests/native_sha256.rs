use openbox_execution::{
    Actor, ApprovalDecision, EffectReceipt, Execution, ExecutionError, Intent, ObserverFrame,
    ObserverPhase, Outcome, Permission, Policy, Source, State, sha256,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    python_source: String,
    manifest_digest: String,
    cases: Vec<ReferenceCase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceCase {
    name: String,
    arguments: String,
    expected: ReferenceResult,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReferenceResult {
    Digest(String),
    Error(String),
}

fn policy(permission: Permission) -> Policy {
    Policy::default()
        .with_grant(
            Actor::Caller("caller".into()),
            sha256::NAME,
            sha256::RESOURCE,
            permission,
        )
        .with_grant(
            Actor::Observer("observer".into()),
            sha256::NAME,
            sha256::RESOURCE,
            permission,
        )
        .with_approver("reviewer")
}

fn call(call_id: &str) -> Source {
    Source::Callable {
        actor: "caller".into(),
        scope: "m1".into(),
        call_id: call_id.into(),
    }
}

#[test]
fn results_and_argument_errors_match_pinned_unchain_tool_invoke() {
    let fixture: Reference =
        serde_json::from_str(include_str!("fixtures/m1-unchain.json")).unwrap();
    assert_eq!(
        fixture.python_source,
        "9af29599b4e93f36eb2b93fefd1abb51907dfff9"
    );
    assert_eq!(
        fixture.manifest_digest,
        "sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b"
    );
    assert_eq!(fixture.cases.len(), 9);

    let mut execution = Execution::new(policy(Permission::Allow));
    for case in fixture.cases {
        let source = call(&case.name);
        let result = sha256::submit(&mut execution, source.clone(), &case.arguments, false);
        match case.expected {
            ReferenceResult::Digest(digest) => {
                let id = result.unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
                sha256::dispatch(&mut execution, id).unwrap();
                let invocation = execution.get(id).unwrap();
                assert_eq!(invocation.source(), &source);
                assert_eq!(invocation.state(), State::Settled(Outcome::Completed));
                assert_eq!(
                    invocation.receipt(),
                    Some(&EffectReceipt::Applied(digest.into_bytes())),
                    "{}",
                    case.name
                );
            }
            ReferenceResult::Error(error) => {
                assert_eq!(error, "invalid_input");
                assert_eq!(result, Err(ExecutionError::InvalidInput), "{}", case.name);
            }
        }
    }
}

#[test]
fn callable_and_observer_wait_for_approval_and_keep_distinct_receipts() {
    let mut execution = Execution::new(policy(Permission::Ask));
    let frame = ObserverFrame {
        run_id: "observer-run".into(),
        generation: 1,
        revision: 1,
        phase: ObserverPhase::AfterModel,
    };
    execution.publish_frame(frame.clone()).unwrap();
    let callable = call("same-local-id");
    let observer = Source::Observer {
        actor: "observer".into(),
        frame: frame.clone(),
        proposal_id: "same-local-id".into(),
    };

    let callable_id =
        sha256::submit(&mut execution, callable.clone(), r#"{"text":"abc"}"#, true).unwrap();
    let observer_id =
        sha256::submit(&mut execution, observer.clone(), r#"{"text":""}"#, true).unwrap();
    assert_ne!(callable_id, observer_id);

    for id in [callable_id, observer_id] {
        assert_eq!(execution.get(id).unwrap().state(), State::AwaitingApproval);
        assert_eq!(
            sha256::dispatch(&mut execution, id),
            Err(ExecutionError::InvalidState)
        );
        assert!(execution.get(id).unwrap().receipt().is_none());
    }
    assert_eq!(
        execution.respond(callable_id, "caller", ApprovalDecision::Allow),
        Err(ExecutionError::Unauthorized)
    );
    for (id, source, digest) in [
        (
            callable_id,
            &callable,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            observer_id,
            &observer,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
    ] {
        execution
            .respond(id, "reviewer", ApprovalDecision::Allow)
            .unwrap();
        sha256::dispatch(&mut execution, id).unwrap();
        let invocation = execution.get(id).unwrap();
        assert_eq!(invocation.source(), source);
        assert_eq!(invocation.state(), State::Settled(Outcome::Completed));
        assert_eq!(
            invocation.receipt(),
            Some(&EffectReceipt::Applied(digest.as_bytes().to_vec())),
        );
        assert_eq!(
            sha256::dispatch(&mut execution, id),
            Err(ExecutionError::InvalidState)
        );
    }

    assert_eq!(
        sha256::submit(
            &mut execution,
            callable.clone(),
            r#"{ "text": "\u0061bc" }"#,
            true
        ),
        Ok(callable_id),
    );
    assert_eq!(
        sha256::submit(&mut execution, callable, r#"{"text":"changed"}"#, true),
        Err(ExecutionError::Conflict),
    );
    execution.close_frame(&frame).unwrap();
    assert_eq!(
        sha256::submit(&mut execution, observer, r#"{"text":""}"#, true),
        Err(ExecutionError::StaleObserver),
    );
}

#[test]
fn blocked_calls_have_no_effect_receipt() {
    let mut execution = Execution::new(policy(Permission::Ask));
    let args = r#"{"text":"abc"}"#;
    assert_eq!(
        sha256::submit(&mut execution, call("headless"), args, false),
        Err(ExecutionError::InteractionUnavailable),
    );
    let unknown_caller = Source::Callable {
        actor: "untrusted-caller".into(),
        scope: "m1".into(),
        call_id: "untrusted".into(),
    };
    assert_eq!(
        sha256::submit(&mut execution, unknown_caller, args, true),
        Err(ExecutionError::Unauthorized)
    );

    let denied_id = sha256::submit(&mut execution, call("denied"), args, true).unwrap();
    let cancelled_id = sha256::submit(&mut execution, call("cancelled"), args, true).unwrap();
    execution
        .respond(denied_id, "reviewer", ApprovalDecision::Deny)
        .unwrap();
    execution
        .respond(cancelled_id, "reviewer", ApprovalDecision::Allow)
        .unwrap();
    execution.cancel(cancelled_id).unwrap();
    for (id, outcome) in [
        (denied_id, Outcome::Denied),
        (cancelled_id, Outcome::Cancelled),
    ] {
        assert_eq!(
            sha256::dispatch(&mut execution, id),
            Err(ExecutionError::InvalidState)
        );
        let invocation = execution.get(id).unwrap();
        assert_eq!(invocation.state(), State::Settled(outcome));
        assert!(invocation.receipt().is_none());
    }
}

#[test]
fn tool_rejects_ambiguous_json_and_bounds_decoded_utf8() {
    let mut execution = Execution::new(policy(Permission::Allow));
    for (name, args) in [
        ("duplicate", r#"{"text":"a","text":"b"}"#),
        ("raw-control", "{\"text\":\"a\nb\"}"),
        ("trailing", r#"{"text":"a"} true"#),
        ("surrogate", r#"{"text":"\ud800"}"#),
    ] {
        assert_eq!(
            sha256::submit(&mut execution, call(name), args, false),
            Err(ExecutionError::InvalidInput),
        );
    }
    let limit = "é".repeat(sha256::MAX_TEXT_BYTES / 2);
    for (id, text, accepted) in [
        ("at-limit", limit.clone(), true),
        ("too-long", limit + "a", false),
    ] {
        let args = serde_json::json!({ "text": text }).to_string();
        assert_eq!(
            sha256::submit(&mut execution, call(id), &args, false).is_ok(),
            accepted
        );
    }
}

#[test]
fn sha256_driver_does_not_dispatch_another_capability() {
    let mut execution = Execution::new(policy(Permission::Allow).with_grant(
        Actor::Caller("caller".into()),
        "other",
        sha256::RESOURCE,
        Permission::Allow,
    ));
    let other = execution
        .submit(
            call("other"),
            Intent {
                capability: "other".into(),
                resource: sha256::RESOURCE.into(),
                arguments: b"abc".to_vec(),
            },
            false,
        )
        .unwrap();
    assert_eq!(
        sha256::dispatch(&mut execution, other),
        Err(ExecutionError::InvalidInput)
    );
    assert_eq!(execution.get(other).unwrap().state(), State::Ready);
    assert!(execution.get(other).unwrap().receipt().is_none());
}
