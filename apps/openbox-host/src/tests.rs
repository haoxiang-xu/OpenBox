use super::*;
use serde_json::{Value, json};

fn call(host: &mut Host, command: Value) -> Result<Value, HostError> {
    let request = serde_json::from_value(json!({
        "version": {"major": 1, "minor": 0},
        "request_id": "request-1",
        "command": command
    }))
    .unwrap();
    host.execute(request)
}

fn open(host: &mut Host) -> (Scope, Value) {
    let snapshot = call(
        host,
        json!({
            "type": "open_session", "epoch": "test-epoch", "expected_revision": "1"
        }),
    )
    .unwrap();
    let scope = serde_json::from_value(json!({
        "epoch": snapshot["epoch"], "session_id": snapshot["session_id"],
        "generation": snapshot["generation"]
    }))
    .unwrap();
    (scope, snapshot)
}

fn submit(
    host: &mut Host,
    scope: &Scope,
    key: &str,
    text: &str,
    scenario: &str,
) -> Result<Value, HostError> {
    call(
        host,
        json!({
            "type": "submit", "scope": scope, "operation_key": key, "expected_revision": "1",
            "text": text, "scenario": scenario
        }),
    )
}

fn operation(host: &mut Host, scope: &Scope, key: &str) -> Value {
    call(
        host,
        json!({"type": "operation", "scope": scope, "operation_key": key}),
    )
    .unwrap()
}

fn response(scope: &Scope, op: &Value, index: usize, decision: &str) -> Value {
    json!({
        "type": "respond", "scope": scope, "operation_id": op["id"], "decision": decision,
        "approval_id": op["approvals"][index]["id"],
        "intent_revision": op["approvals"][index]["intent_revision"]
    })
}

#[test]
fn one_session_can_reattach_after_a_unicode_run_is_admitted() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    let op = submit(&mut host, &scope, "alpha", "校对🧪", "single").unwrap();
    assert_eq!(op["state"], "running");
    assert!(host.advance());
    let (reattached, snapshot) = open(&mut host);
    assert_eq!(scope, reattached);
    assert_eq!(snapshot["operations"][0]["id"], op["id"]);
    assert!(
        snapshot["operations"][0]["output"]
            .as_str()
            .unwrap()
            .contains("校对🧪")
    );
}

#[test]
fn same_operation_key_replays_the_original_and_different_intent_conflicts() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    let first = submit(&mut host, &scope, "alpha", "hello", "single").unwrap();
    let cursor = host.current_cursor();
    assert_eq!(
        submit(&mut host, &scope, "alpha", "hello", "single").unwrap(),
        first
    );
    assert_eq!(host.current_cursor(), cursor);
    assert_eq!(
        submit(&mut host, &scope, "alpha", "changed", "single")
            .unwrap_err()
            .code,
        "Conflict"
    );
    assert_eq!(
        submit(&mut host, &scope, "alpha", "hello", "parallel")
            .unwrap_err()
            .code,
        "Conflict"
    );
}

#[test]
fn each_approval_is_bound_to_its_intent_and_only_approved_effect_is_recorded() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    submit(&mut host, &scope, "alpha", "pair", "parallel").unwrap();
    host.advance();
    host.advance();
    let waiting = operation(&mut host, &scope, "alpha");
    assert_eq!(waiting["state"], "awaiting_approval");
    assert_ne!(waiting["approvals"][0]["id"], waiting["approvals"][1]["id"]);
    let mut stale = response(&scope, &waiting, 0, "allow");
    stale["intent_revision"] = json!("stale");
    assert_eq!(call(&mut host, stale).unwrap_err().code, "Conflict");
    let approved = response(&scope, &waiting, 0, "allow");
    let once = call(&mut host, approved.clone()).unwrap();
    assert_eq!(call(&mut host, approved).unwrap(), once);
    assert_eq!(once["state"], "awaiting_approval");
    assert_eq!(once["effects"], 0);
    assert_eq!(
        call(&mut host, response(&scope, &waiting, 0, "deny"))
            .unwrap_err()
            .code,
        "Conflict"
    );
    call(&mut host, response(&scope, &waiting, 1, "deny")).unwrap();
    host.advance();
    let result = operation(&mut host, &scope, "alpha");
    assert_eq!(result["effects"], 1);
    assert_eq!(result["state"], "denied");
    let evidence = call(
        &mut host,
        json!({"type": "artifact", "scope":scope, "artifact_id":result["artifact_id"]}),
    )
    .unwrap();
    assert_eq!(evidence["operation_id"], result["id"]);
}

#[test]
fn stop_is_acknowledged_before_terminal_and_fences_an_accepted_approval() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    submit(&mut host, &scope, "alpha", "stop", "single").unwrap();
    host.advance();
    host.advance();
    let waiting = operation(&mut host, &scope, "alpha");
    call(&mut host, response(&scope, &waiting, 0, "allow")).unwrap();
    let stop = json!({"type":"cancel", "scope":scope, "operation_id":waiting["id"]});
    assert_eq!(
        call(&mut host, stop.clone()).unwrap()["state"],
        "cancel_requested"
    );
    host.advance();
    let final_state = call(&mut host, stop).unwrap();
    assert_eq!(final_state["state"], "cancelled");
    assert_eq!(final_state["effects"], 0);
    assert!(final_state["artifact_id"].is_null());
}

#[test]
fn replay_uses_snapshot_cursor_and_rejects_other_epochs() {
    let mut host = Host::new("test-epoch".into());
    let (scope, snapshot) = open(&mut host);
    let first = submit(&mut host, &scope, "alpha", "hello", "single").unwrap();
    host.advance();
    let events = host
        .events_after(&scope, snapshot["cursor"].as_str().unwrap())
        .unwrap();
    assert_eq!(events.len(), 2);
    assert_ne!(events[0].cursor, events[1].cursor);
    let first_event = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(first_event["operation"]["id"], first["id"]);
    let stale = Scope {
        epoch: "former-epoch".into(),
        ..scope
    };
    assert_eq!(
        host.events_after(&stale, "0").unwrap_err().code,
        "ResumeUnavailable"
    );
}

#[test]
fn rotated_event_history_requires_a_fresh_snapshot_without_losing_the_operation() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    for index in 0..MAX_OPERATIONS {
        submit(
            &mut host,
            &scope,
            &format!("key-{index}"),
            "queued",
            "single",
        )
        .unwrap();
    }
    host.advance();
    host.advance();

    assert_eq!(
        host.events_after(&scope, "0").unwrap_err().code,
        "CursorGap"
    );
    let snapshot = call(&mut host, json!({"type":"snapshot", "scope":scope})).unwrap();
    assert_eq!(
        snapshot["operations"].as_array().unwrap().len(),
        MAX_OPERATIONS
    );
    let cursor = snapshot["cursor"].as_str().unwrap();
    assert!(host.events_after(&scope, cursor).unwrap().is_empty());
    assert_eq!(
        operation(&mut host, &scope, "key-0")["state"],
        "awaiting_approval"
    );
}

#[test]
fn unknown_fields_and_wrong_protocol_are_rejected() {
    let mut host = Host::new("test-epoch".into());
    let request = serde_json::from_value::<Request>(json!({
        "version": {"major": 1, "minor": 0}, "request_id": "x",
        "command": {"type": "negotiate", "unrecognized": true}
    }));
    assert!(request.is_err());
    let request = serde_json::from_value::<Request>(json!({
        "version": {"major": 2, "minor": 0}, "request_id": "x",
        "command": {"type": "negotiate"}
    }))
    .unwrap();
    assert_eq!(host.execute(request).unwrap_err().code, "Unsupported");
}

#[test]
fn exhausted_operation_capacity_is_bounded_and_refresh_still_works() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    for index in 0..MAX_OPERATIONS {
        assert!(submit(&mut host, &scope, &format!("op-{index}"), "hello", "single").is_ok());
    }
    assert_eq!(
        submit(&mut host, &scope, "overflow", "hello", "single")
            .unwrap_err()
            .code,
        "ResourceExhausted"
    );
    assert_eq!(operation(&mut host, &scope, "op-0")["key"], "op-0");
}

#[test]
fn a_binding_change_pins_admitted_sessions_and_keeps_their_own_event_cursors() {
    let mut host = Host::new("test-epoch".into());
    let (scope_a, _) = open(&mut host);
    let a = submit(&mut host, &scope_a, "same-key", "A", "single").unwrap();
    host.advance();
    host.advance();
    let cursor_a = host
        .events_after(&scope_a, "0")
        .unwrap()
        .last()
        .unwrap()
        .cursor
        .clone();

    let select = json!({
        "type": "select_fixture_binding", "epoch": "test-epoch",
        "expected_revision": "1", "bundle_id": "c1-fixture-v2"
    });
    let binding_b = call(&mut host, select.clone()).unwrap();
    assert_eq!(binding_b["revision"], "2");
    assert_eq!(call(&mut host, select).unwrap_err().code, "Conflict");
    let session_b = call(&mut host, json!({
        "type": "open_session", "epoch": "test-epoch", "expected_revision": binding_b["revision"]
    })).unwrap();
    let scope_b: Scope = serde_json::from_value(json!({
        "epoch": session_b["epoch"], "session_id": session_b["session_id"],
        "generation": session_b["generation"]
    }))
    .unwrap();
    assert_ne!(scope_a, scope_b);
    assert_eq!(session_b["cursor"], "0");
    assert_eq!(session_b["bundle_id"], "c1-fixture-v2");
    assert!(session_b["operations"].as_array().unwrap().is_empty());
    let b = call(
        &mut host,
        json!({
            "type": "submit", "scope": scope_b, "expected_revision": session_b["revision"],
            "operation_key": "same-key", "text": "B", "scenario": "single"
        }),
    )
    .unwrap();
    assert_ne!(a["id"], b["id"]);
    assert!(host.events_after(&scope_a, &cursor_a).unwrap().is_empty());

    let waiting_a = operation(&mut host, &scope_a, "same-key");
    assert_eq!(
        call(&mut host, response(&scope_b, &waiting_a, 0, "allow"))
            .unwrap_err()
            .code,
        "NotFound"
    );
    call(&mut host, response(&scope_a, &waiting_a, 0, "allow")).unwrap();
    host.advance();
    let result_a = operation(&mut host, &scope_a, "same-key");
    assert_eq!(result_a["id"], a["id"]);
    assert_eq!(result_a["bundle_id"], "c1-fixture-v1");
    assert_eq!(result_a["state"], "completed");
    assert_eq!(result_a["effects"], 1);
    assert_eq!(operation(&mut host, &scope_b, "same-key")["effects"], 0);
}

#[test]
fn reselecting_an_old_fixture_does_not_reuse_its_session_or_allow_stale_selection() {
    let mut host = Host::new("test-epoch".into());
    let (original_scope, _) = open(&mut host);
    submit(&mut host, &original_scope, "first", "old session", "single").unwrap();

    for (current, bundle) in [(1, FIXTURE_B), (2, FIXTURE_A), (3, FIXTURE_B)] {
        let binding = call(
            &mut host,
            json!({
                "type": "select_fixture_binding", "epoch": "test-epoch",
                "expected_revision": current.to_string(), "bundle_id": bundle
            }),
        )
        .unwrap();
        let snapshot = call(&mut host, json!({
            "type": "open_session", "epoch": "test-epoch", "expected_revision": binding["revision"]
        })).unwrap();
        assert_ne!(snapshot["session_id"], original_scope.session_id);
        assert!(snapshot["operations"].as_array().unwrap().is_empty());
    }

    let stale = call(
        &mut host,
        json!({
            "type": "select_fixture_binding", "epoch": "test-epoch",
            "expected_revision": "1", "bundle_id": FIXTURE_A
        }),
    )
    .unwrap_err();
    assert_eq!(stale.code, "Conflict");
    let full = call(
        &mut host,
        json!({
            "type": "select_fixture_binding", "epoch": "test-epoch",
            "expected_revision": MAX_SESSIONS.to_string(), "bundle_id": FIXTURE_A
        }),
    )
    .unwrap_err();
    assert_eq!(full.code, "ResourceExhausted");
    assert_eq!(
        operation(&mut host, &original_scope, "first")["bundle_id"],
        FIXTURE_A
    );
    assert_eq!(
        call(&mut host, json!({"type":"negotiate"})).unwrap()["binding"]["bundle_id"],
        FIXTURE_B
    );
}

#[test]
fn question_is_separate_from_approval_and_fenced_on_stop() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    submit(
        &mut host,
        &scope,
        "question",
        "choose",
        "question_then_approval",
    )
    .unwrap();
    host.advance();
    host.advance();
    let waiting = operation(&mut host, &scope, "question");
    assert_eq!(waiting["state"], "awaiting_input");
    assert_eq!(waiting["effects"], 0);
    let q = &waiting["question"];
    assert_eq!(
        q["choices"],
        json!([{"id":"summary","label":"Summary"},{"id":"details","label":"Details"}])
    );
    let answer = json!({"type":"answer_question","scope":scope,"operation_id":waiting["id"],"question_id":q["id"],"intent_revision":q["intent_revision"],"choice_id":"summary"});
    let mut wrong = answer.clone();
    wrong["choice_id"] = json!("other");
    assert!(call(&mut host, wrong).is_err());
    let mut stale = answer.clone();
    stale["intent_revision"] = json!("old");
    assert!(call(&mut host, stale).is_err());
    assert!(call(&mut host, json!({"type":"respond","scope":scope,"operation_id":waiting["id"],"approval_id":q["id"],"intent_revision":q["intent_revision"],"decision":"allow"})).is_err());
    let once = call(&mut host, answer.clone()).unwrap();
    let cursor = host.current_cursor();
    assert_eq!(call(&mut host, answer.clone()).unwrap(), once);
    assert_eq!(host.current_cursor(), cursor);
    let mut conflict = answer.clone();
    conflict["choice_id"] = json!("details");
    assert!(call(&mut host, conflict).is_err());
    host.advance();
    let approval = operation(&mut host, &scope, "question");
    assert_eq!(approval["state"], "awaiting_approval");
    assert_eq!(approval["effects"], 0);
    assert_eq!(call(&mut host, answer.clone()).unwrap(), once);
    let mut wrong_kind = answer.clone();
    wrong_kind["question_id"] = approval["approvals"][0]["id"].clone();
    assert!(call(&mut host, wrong_kind).is_err());
    call(
        &mut host,
        json!({"type":"cancel","scope":scope,"operation_id":waiting["id"]}),
    )
    .unwrap();
    assert!(call(&mut host, answer).is_err());
    host.advance();
    assert_eq!(operation(&mut host, &scope, "question")["effects"], 0);
}

#[test]
fn existing_fixture_omits_question_field() {
    let mut host = Host::new("test-epoch".into());
    let (scope, _) = open(&mut host);
    let op = submit(&mut host, &scope, "old", "hello", "single").unwrap();
    assert!(op.get("question").is_none());
    host.advance();
    host.advance();
    assert!(
        operation(&mut host, &scope, "old")
            .get("question")
            .is_none()
    );
}
