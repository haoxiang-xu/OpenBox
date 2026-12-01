use openbox_context::{ContextError, estimate_context_tokens, resolve_context_budget, trim};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/m3-unchain.json")).unwrap()
}

#[test]
fn budgets_and_estimates_match_pinned_unchain() {
    let fixture = fixture();
    assert_eq!(
        fixture["python_source"],
        "9af29599b4e93f36eb2b93fefd1abb51907dfff9"
    );
    assert_eq!(
        fixture["manifest_digest"],
        "sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b"
    );
    for case in fixture["budgets"].as_array().unwrap() {
        let budget = resolve_context_budget(
            case["window"].as_u64().unwrap().try_into().unwrap(),
            case["reserve"].as_i64(),
            case["margin"].as_i64(),
        );
        if case["expected"].is_null() {
            assert!(matches!(budget, Err(ContextError::BudgetExceeded)));
        } else {
            let mut expected = case["expected"].as_object().unwrap().clone();
            assert_eq!(
                expected.remove("schema").unwrap(),
                "unchain.context_budget.v1"
            );
            assert_eq!(json!(budget.unwrap()), Value::Object(expected));
        }
    }
    for case in fixture["estimates"].as_array().unwrap() {
        let estimate = estimate_context_tokens(case["messages"].as_array().unwrap()).unwrap();
        assert_eq!(json!(estimate), case["expected"]);
    }
}

#[test]
fn trim_preserves_the_exact_model_view_and_resolves_each_archived_source() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 77);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let messages = case["messages"].as_array().unwrap();
        let saved = messages.clone();
        let budget = case["budget"].as_u64().unwrap();
        let overhead = case["overhead"].as_u64().unwrap();
        let expected = &case["expected"];
        let result = trim(messages, budget, overhead);
        if let Some(error) = expected["error"].as_str() {
            let failure = result.unwrap_err();
            match error {
                "over_budget" => assert_eq!(failure, ContextError::BudgetExceeded, "{name}"),
                "projected_source" => assert_eq!(failure, ContextError::ProjectedSource, "{name}"),
                _ => panic!("unknown golden error: {error}"),
            }
            continue;
        }

        let reduced = result.unwrap_or_else(|err| panic!("{name}: {err}"));
        assert_eq!(json!(reduced.messages()), expected["kept"], "{name}");
        assert_eq!(
            reduced.estimate().total_tokens,
            expected["tokens"].as_u64().unwrap(),
            "{name}"
        );
        let materialized: Vec<Value> = reduced
            .messages()
            .iter()
            .map(|row| row.as_ref().clone())
            .collect();
        assert_eq!(
            estimate_context_tokens(&materialized).unwrap(),
            reduced.estimate(),
            "{name}"
        );
        assert!(reduced.estimate().total_tokens + overhead <= budget);
        assert_eq!(messages, &saved, "source changed in {name}");

        let Some(archive) = reduced.archive() else {
            assert!(expected["archive"].is_null(), "{name}");
            continue;
        };
        let baseline = &expected["archive"];
        assert_eq!(
            archive.id(),
            baseline["archive_id"].as_str().unwrap(),
            "{name}"
        );
        assert_eq!(
            json!(archive.tool_chain()),
            baseline["tool_chain"],
            "{name}"
        );
        for (i, (reference, original)) in baseline["source_ids"]
            .as_array()
            .unwrap()
            .iter()
            .zip(baseline["messages"].as_array().unwrap())
            .enumerate()
        {
            let reference = reference.as_str().unwrap();
            assert_eq!(archive.source_id(i).as_deref(), Some(reference));
            assert_eq!(
                archive.read(reference).unwrap(),
                original,
                "{name}: {reference}"
            );
        }
        let page = archive
            .page(baseline["page"]["source_id"].as_str().unwrap(), 3, 17)
            .unwrap();
        assert_eq!(json!(page), baseline["page"], "{name}");
        assert!(archive.read("message-0000000000000000-0").is_err());
    }
}

#[test]
fn multi_page_unicode_evidence_round_trips_without_losing_bytes() {
    let original =
        json!({"role":"tool","tool_call_id":"lookup","content":"中😀e\\\r\n".repeat(2000)});
    let source = [
        json!({"role":"user","content":"find evidence"}),
        json!({"type":"function_call","call_id":"lookup","name":"read","arguments":"{}"}),
        original.clone(),
        json!({"role":"user","content":"continue"}),
    ];
    let view = trim(&source, 250, 0).unwrap();
    let archive = view.archive().unwrap();
    let id = archive.source_id(2).unwrap();
    let mut offset = 0;
    let mut stitched = String::new();
    loop {
        let page = archive.page(&id, offset, 997).unwrap();
        assert_eq!(page.offset, offset);
        assert!(page.text.chars().count() <= 997);
        assert!(page.message.is_none());
        stitched.push_str(&page.text);
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(serde_json::from_str::<Value>(&stitched).unwrap(), original);
    assert!(archive.page(&id, usize::MAX, 17).is_err());
    assert!(archive.page(&id, 0, 4097).is_err());
    assert_eq!(archive.read(&id).unwrap(), &original);
}

#[test]
fn recognized_tool_items_without_correlation_cannot_be_trimmed() {
    let source = [
        json!({"role":"user", "content":"a".repeat(8000)}),
        json!({"role":"assistant", "tool_calls":[{"function":{"name":"read"}}]}),
        json!({"role":"user", "content":"latest"}),
    ];
    assert_eq!(
        trim(&source, 250, 0).unwrap_err(),
        ContextError::InvalidToolLink
    );
}

#[test]
fn simultaneously_outstanding_calls_must_have_distinct_identities() {
    let call = json!({"role":"assistant", "parts":[{"function_call":{"name":"read","args":{}}}]});
    let result = json!({"role":"user", "parts":[{"function_response":{"name":"read","response":"evidence"}}]});
    let source = [
        json!({"role":"user", "content":"a".repeat(2000)}),
        call.clone(),
        call,
        result.clone(),
        result,
        json!({"role":"user", "content":"latest"}),
    ];
    assert_eq!(
        trim(&source, 250, 0).unwrap_err(),
        ContextError::InvalidToolLink
    );
}

#[test]
fn duplicate_calls_or_results_within_one_message_are_rejected() {
    let histories = [
        vec![
            json!({"role":"assistant","tool_calls":[
                {"id":"x","function":{"name":"read","arguments":"{}"}},
                {"id":"x","function":{"name":"read","arguments":"{}"}}
            ]}),
            json!({"role":"tool","tool_call_id":"x","content":"one result"}),
        ],
        vec![
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"x","name":"read","input":{}},
                {"type":"tool_use","id":"x","name":"read","input":{}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"x","content":"one result"}]}),
        ],
        vec![
            json!({"role":"assistant","parts":[
                {"function_call":{"name":"read","args":{}}},
                {"function_call":{"name":"read","args":{}}}
            ]}),
            json!({"role":"user","parts":[{"function_response":{"name":"read","response":"one result"}}]}),
        ],
        vec![
            json!({"type":"function_call","call_id":"x","name":"read","arguments":"{}"}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"x","content":"first result"},
                {"type":"tool_result","tool_use_id":"x","content":"second result"}
            ]}),
        ],
    ];
    for history in histories {
        let mut source = vec![json!({"role":"user","content":"x".repeat(2000)})];
        source.extend(history);
        source.push(json!({"role":"user","content":"latest"}));
        for budget in [250, 10000] {
            assert_eq!(
                trim(&source, budget, 0).unwrap_err(),
                ContextError::InvalidToolLink
            );
        }
    }
}

#[test]
fn a_direct_result_with_tool_role_is_one_source_and_conflicting_aliases_fail() {
    let mut source = [
        json!({"role":"user","content":"x".repeat(2000)}),
        json!({"type":"function_call","call_id":"x","name":"read","arguments":"{}"}),
        json!({"type":"function_call_output","role":"tool","call_id":"x","tool_call_id":"x","content":"original"}),
        json!({"role":"user","content":"latest"}),
    ];
    let view = trim(&source, 250, 0).unwrap();
    let archive = view.archive().unwrap();
    assert_eq!(archive.tool_chain().len(), 1);
    assert_eq!(archive.tool_chain()[0].result_source_ids.len(), 1);

    for optional_alias in [Value::Null, json!("")] {
        source[2]["tool_call_id"] = optional_alias;
        assert!(trim(&source, 250, 0).is_ok());
    }
    source[2]["tool_call_id"] = json!("other-call");
    assert_eq!(
        trim(&source, 250, 0).unwrap_err(),
        ContextError::InvalidToolLink
    );
}
