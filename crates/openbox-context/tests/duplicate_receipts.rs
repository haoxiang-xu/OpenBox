use openbox_context::{ContextError, trim};
use serde_json::{Value, json};

fn call(id: &str) -> Value {
    json!({"role":"assistant","parts":[{"function_call":{"name":id,"args":{"path":"evidence"}}}]})
}

fn result(id: &str) -> Value {
    json!({"role":"user","parts":[{"function_response":{"name":id,"response":{"observed":"exact"}}}]})
}

#[test]
fn repeated_completed_result_cannot_survive_without_its_archived_call() {
    let history = [
        json!({"role":"user","content":"old evidence ".repeat(300)}),
        call("read"),
        result("read"),
        json!({"role":"user","content":"continue"}),
        result("read"),
        json!({"role":"user","content":"latest"}),
    ];
    for budget in [250, 10_000] {
        assert_eq!(
            trim(&history, budget, 0).unwrap_err(),
            ContextError::InvalidToolLink
        );
    }
}

#[test]
fn sequential_reuse_of_a_completed_tool_identity_keeps_two_exchanges() {
    let history = [
        json!({"role":"user","content":"old evidence ".repeat(300)}),
        call("read"),
        result("read"),
        call("read"),
        result("read"),
        json!({"role":"user","content":"latest"}),
    ];
    let reduced = trim(&history, 250, 0).unwrap();
    let archived = reduced.archive().unwrap();
    assert_eq!(archived.tool_chain().len(), 2);
    assert_eq!(
        archived.read(&archived.source_id(1).unwrap()).unwrap(),
        &history[1]
    );
    assert_eq!(
        archived.read(&archived.source_id(4).unwrap()).unwrap(),
        &history[4]
    );
}

#[test]
fn foreign_result_still_pins_its_original_turn() {
    let history = [
        json!({"role":"user","content":"old evidence ".repeat(300)}),
        call("read"),
        result("read"),
        json!({"role":"user","content":"continue"}),
        result("another-call"),
        json!({"role":"user","content":"latest"}),
    ];
    let reduced = trim(&history, 250, 0).unwrap();
    assert!(
        reduced
            .messages()
            .iter()
            .any(|message| message.as_ref() == &history[4])
    );
    assert_eq!(reduced.archive().unwrap().tool_chain().len(), 1);
}
