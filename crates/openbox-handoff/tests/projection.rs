//! H08-B0 positive (golden) and negative evidence over the fixed Unchain
//! producer samples. Set OPENBOX_BLESS=1 to rewrite the golden files after a
//! reviewed contract change.

use openbox_handoff::{canonical, matrix, preview};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn load(rel: &str) -> Value {
    serde_json::from_slice(&std::fs::read(root().join(rel)).unwrap()).unwrap()
}

fn golden(rel: &str, actual: &Value) {
    let path = root().join(rel);
    // Re-read canonical bytes so key order is sorted whether or not the
    // workspace build unifies serde_json/preserve_order.
    let sorted: Value = serde_json::from_slice(&canonical::canonical_bytes(actual)).unwrap();
    let text = serde_json::to_string_pretty(&sorted).unwrap() + "\n";
    if std::env::var_os("OPENBOX_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(expected, text, "golden mismatch for {rel}");
}

fn source(chat: &str) -> Value {
    load(&format!("unchain-9fa2496/chat-{chat}.json"))
}

fn request(chat: &str, target: &str) -> Value {
    load(&format!("requests/chat-{chat}.{target}.json"))
}

/// Re-seal an edited event so only the intended defect remains.
fn reseal(src: &mut Value, index: usize) {
    let event = src["events"][index]["event"].clone();
    src["events"][index]["event_sha256"] = json!(canonical::digest(&event));
}

fn reject(src: &Value, req: &Value, code: &str) {
    let before = canonical::canonical_bytes(src);
    let err = preview(src, req).expect_err("must reject");
    assert_eq!(err.code, code, "{err:?}");
    assert_eq!(err.to_json()["schema"], "openbox.handoff.error.v1");
    // Rejection never changes the canonical history it was given.
    assert_eq!(before, canonical::canonical_bytes(src));
}

#[test]
fn golden_previews_are_deterministic_for_every_target() {
    for chat in ["a", "b"] {
        for target in ["codex-acp", "claude-acp", "openbox-native"] {
            let src = source(chat);
            let req = request(chat, target);
            let first = preview(&src, &req).unwrap();
            let second = preview(&src, &req).unwrap();
            assert_eq!(
                canonical::canonical_bytes(&first),
                canonical::canonical_bytes(&second)
            );
            golden(&format!("expected/chat-{chat}.{target}.json"), &first);
        }
    }
}

#[test]
fn capability_matrix_is_published() {
    golden("capability-matrix.json", &matrix::matrix_json());
    let m = matrix::matrix_json();
    for t in m["targets"].as_array().unwrap() {
        assert_eq!(t["content"]["execution_authority"], "unsupported");
        assert_eq!(t["content"]["native_tool_replay"], "unsupported");
        assert_eq!(t["content"]["attachment"], "unknown");
    }
}

#[test]
fn preview_preserves_pairs_corrections_unknown_and_unfinished_work() {
    let p = preview(&source("a"), &request("a", "codex-acp")).unwrap();
    let kinds: Vec<&str> = p["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_text",
            "tool_exchange",
            "assistant_text",
            "user_text",
            "tool_unknown_outcome",
            "run_interrupted",
            "user_text",
            "tool_unfinished",
            "run_interrupted"
        ]
    );
    let exchange = &p["items"][1];
    let seqs: Vec<u64> = exchange["refs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["store_seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, [3, 4, 5], "call, start and result stay together");
    assert_eq!(
        p["items"][3]["text"],
        "Correction: I meant the version in Cargo.lock, not config.toml."
    );
    assert_eq!(p["items"][4]["source_role"], "tool");
    let wire = p["wire"]["prompt"][0]["text"].as_str().unwrap();
    assert!(wire.contains("outcome UNKNOWN"));
    assert!(wire.contains("NOT DISPATCHED"));
    // Producer-redacted credential stays redacted; no execution authority leaks.
    assert!(!wire.contains("sk-live"));
    let all = String::from_utf8(canonical::canonical_bytes(&p)).unwrap();
    for banned in [
        "execution_subject\":{",
        "approval_receipt",
        "execution_fence",
        "fencing_sequence",
    ] {
        assert!(!all.contains(banned), "{banned} leaked");
    }
    let withheld: Vec<(u64, &str)> = p["withheld"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["store_seq"].as_u64().unwrap(),
                w["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        withheld,
        [
            (4, "execution_authority"),
            (5, "execution_authority"),
            (11, "execution_authority")
        ]
    );
}

#[test]
fn native_target_keeps_source_roles_and_never_emits_tool_use() {
    let p = preview(&source("a"), &request("a", "openbox-native")).unwrap();
    let roles: Vec<&str> = p["wire"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    for pair in roles.windows(2) {
        assert_ne!(pair[0], pair[1], "consecutive roles merged");
    }
    assert_eq!(roles.first(), Some(&"user"));
    let all = String::from_utf8(canonical::canonical_bytes(&p["wire"])).unwrap();
    assert!(!all.contains("tool_use"));
    assert!(all.contains("[historical record, not executable]"));
}

#[test]
fn partial_range_selects_only_complete_turns() {
    let src = source("a");
    let mut req = request("a", "claude-acp");
    req["range"] = json!({"start_store_seq": 8, "end_store_seq": 12});
    let p = preview(&src, &req).unwrap();
    assert_eq!(p["source"]["range"]["start"]["store_seq"], 8);
    assert_eq!(p["items"].as_array().unwrap().len(), 3);
}

#[test]
fn rejects_wrong_versions() {
    let req = request("a", "codex-acp");
    let mut src = source("a");
    src["schema"] = json!("openbox.handoff.source.v2");
    reject(&src, &req, "schema_version_unsupported");

    let mut bad_req = req.clone();
    bad_req["schema"] = json!("openbox.handoff.preview_request.v0");
    reject(&source("a"), &bad_req, "schema_version_unsupported");

    let mut src = source("a");
    src["producer"]["commit"] = json!("0".repeat(40));
    reject(&src, &req, "producer_unsupported");

    let mut src = source("a");
    src["events"][0]["event"]["schema"] = json!("unchain.journal_event.v2");
    reseal(&mut src, 0);
    reject(&src, &req, "schema_version_unsupported");

    let mut bad_req = req.clone();
    bad_req["target"] = json!("gemini-cli");
    reject(&source("a"), &bad_req, "target_unsupported");
}

#[test]
fn rejects_unknown_fields_strictly() {
    let req = request("a", "codex-acp");
    let mut src = source("a");
    src["note"] = json!("extra");
    reject(&src, &req, "schema_invalid");

    let mut bad_req = req.clone();
    bad_req["include_secrets"] = json!(true);
    reject(&source("a"), &bad_req, "schema_invalid");

    let mut src = source("a");
    src["events"][2]["event"]["payload"]["approval"] = json!("allow");
    reseal(&mut src, 2);
    reject(&src, &req, "schema_invalid");
}

#[test]
fn rejects_missing_and_tampered_sources() {
    let req = request("a", "codex-acp");
    let mut src = source("a");
    src["events"].as_array_mut().unwrap().remove(5);
    reject(&src, &req, "source_missing");

    let mut beyond = req.clone();
    beyond["range"]["end_store_seq"] = json!(17);
    reject(&source("a"), &beyond, "source_missing");

    let mut src = source("a");
    src["events"][1]["event"]["payload"]["message"]["content"] =
        json!("What version does Cargo.lock declare?");
    reject(&src, &req, "digest_mismatch");
    reseal(&mut src, 1);
    reject(&src, &req, "digest_mismatch"); // content_sha256 still binds the text

    let mut src = source("a");
    let dup = src["events"][3].clone();
    src["events"].as_array_mut().unwrap().insert(4, dup);
    reject(&src, &req, "duplicate_event");

    let mut src = source("a");
    src["watermark"]["store_seq"] = json!(15);
    reject(&src, &req, "watermark_mismatch");

    let mut inverted = req.clone();
    inverted["range"] = json!({"start_store_seq": 9, "end_store_seq": 3});
    reject(&source("a"), &inverted, "range_invalid");
}

#[test]
fn rejects_cross_scope_and_stale_binding() {
    let req = request("a", "codex-acp");
    let mut src = source("a");
    src["events"][1]["event"]["attempt"]["generation"]["execution_id"] = json!("execution-chat-b");
    reseal(&mut src, 1);
    reject(&src, &req, "cross_scope");

    let mut src = source("a");
    src["events"][5]["event"]["payload"]["run_id"] = json!("attempt-2");
    reseal(&mut src, 5);
    reject(&src, &req, "cross_scope");

    let mut other_chat = req.clone();
    other_chat["chat_id"] = json!("chat-b");
    reject(&source("a"), &other_chat, "cross_scope");

    let mut stale = req.clone();
    stale["binding"]["revision"] = json!("rev-0");
    reject(&source("a"), &stale, "binding_revision_mismatch");
}

#[test]
fn rejects_incomplete_tool_pairs() {
    let src = source("a");
    let mut req = request("a", "codex-acp");
    for (start, end) in [(4, 16), (5, 7), (1, 3), (1, 4)] {
        req["range"] = json!({"start_store_seq": start, "end_store_seq": end});
        reject(&src, &req, "incomplete_tool_pair");
    }
    // Same open call at the watermark: the run is still in flight.
    let mut live = source("a");
    live["events"].as_array_mut().unwrap().truncate(4);
    live["watermark"] = json!({
        "store_seq": 4,
        "event_id": live["events"][3]["event"]["event_id"].clone(),
    });
    req["range"] = json!({"start_store_seq": 1, "end_store_seq": 4});
    reject(&live, &req, "run_in_progress");
}

#[test]
fn rejects_unsupported_content_and_over_budget() {
    let req = request("a", "codex-acp");
    let mut src = source("a");
    src["events"][1]["event"]["payload"]["attachments"] = json!([]);
    reseal(&mut src, 1);
    reject(&src, &req, "unsupported_content");

    for kind in [
        "tool_confirmation_requested",
        "handoff.recorded",
        "runtime_event",
    ] {
        let mut src = source("a");
        src["events"][0]["event"]["event_type"] = json!(kind);
        reseal(&mut src, 0);
        reject(&src, &req, "unsupported_content");
    }

    let mut src = source("a");
    src["events"][5]["event"]["payload"]["content"] = json!([{"type": "text", "text": "x"}]);
    reseal(&mut src, 5);
    reject(&src, &req, "unsupported_content");

    let mut small = req.clone();
    small["budget_bytes"] = json!(512);
    reject(&source("a"), &small, "over_budget");
    small["budget_bytes"] = json!(0);
    reject(&source("a"), &small, "budget_invalid");
}

#[test]
fn opaque_secret_handles_are_withheld() {
    let mut src = source("a");
    src["events"][2]["event"]["payload"]["arguments"]["token"] = json!({
        "schema": "unchain.opaque_secret_handle.v1",
        "handle_id": "vault-handle-77",
        "label": "deploy token",
        "scope": "chat-a",
    });
    reseal(&mut src, 2);
    let p = preview(&src, &request("a", "codex-acp")).unwrap();
    let all = String::from_utf8(canonical::canonical_bytes(&p)).unwrap();
    assert!(!all.contains("vault-handle-77"));
    assert!(all.contains("[secret withheld]"));
    assert!(
        p["withheld"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["reason"] == "secret" && w["store_seq"] == 3)
    );
}
