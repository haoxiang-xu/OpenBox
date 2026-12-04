//! Canonical transcript ↔ model view for the native Ollama run (H17).
//!
//! The run keeps one canonical transcript in the OpenAI-chat shape that
//! `openbox-context` understands. Before every model request the transcript is
//! planned with `openbox_context::trim` against the provider window, and the
//! resulting view (not the transcript) is converted to genai messages. The
//! conversion accepts a closed set of shapes; anything else fails before dispatch
//! instead of being dropped or guessed.

use std::borrow::Cow;

use genai::chat::{ChatMessage, MessageContent, ToolCall, ToolResponse};
use openbox_context::{ContextBudget, ContextError, estimate_context_tokens};
use serde_json::{Map, Value, json};

/// Canonical user message.
pub(crate) fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

/// Canonical assistant message. Tool calls keep the provider call ID and the
/// decoded argument object.
pub(crate) fn assistant(text: &str, calls: &[&ToolCall]) -> Value {
    let mut message = Map::new();
    message.insert("role".into(), "assistant".into());
    message.insert("content".into(), text.into());
    if !calls.is_empty() {
        let calls = calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.call_id,
                    "type": "function",
                    "function": {"name": call.fn_name, "arguments": call.fn_arguments},
                })
            })
            .collect::<Vec<_>>();
        message.insert("tool_calls".into(), calls.into());
    }
    Value::Object(message)
}

/// Canonical tool result.
pub(crate) fn tool_result(call_id: &str, content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": call_id, "content": content})
}

/// Placeholder for the SHA-256 exchange every run must still make after its
/// archive reads: one call with a 256-byte argument and its 64-hex result.
/// It is a policy reserve, not an upper bound: a larger SHA-256 proposal is
/// still checked before approval and fails the run without executing.
pub(crate) fn effect_reserve() -> [Value; 2] {
    const ID: &str = "openbox-effect-reserve";
    [
        json!({"role": "assistant", "content": "", "tool_calls": [{
            "id": ID, "type": "function",
            "function": {"name": openbox_execution::sha256::NAME, "arguments": {"text": "x".repeat(256)}},
        }]}),
        tool_result(ID, &"0".repeat(64)),
    ]
}

/// Worst case of one more archive read exchange that ends in a refusal: a
/// read proposal with 512 bytes of plain text, a 256-byte call ID and
/// 512 bytes of arguments, answered by the longest refusal. The reader is only
/// offered while this and `effect_reserve` both still fit, and an actual read
/// proposal is accepted only if it costs no more than this reserve under the
/// same estimator the budget uses (`openbox_context::cost_within`), so the
/// check and the budget cannot measure different things.
pub(crate) fn read_reserve() -> [Value; 2] {
    let id = "r".repeat(256);
    [
        json!({"role": "assistant", "content": "x".repeat(512), "tool_calls": [{
            "id": id, "type": "function",
            "function": {"name": "context_archive_read",
                         "arguments": {"pad": "x".repeat(512)}},
        }]}),
        tool_result(&id, &crate::archive_tool::longest_refusal(&id)),
    ]
}

/// The archive marker with `read_tool` set to null, for a request that does
/// not offer the reader. Any other message is returned unchanged.
pub(crate) fn without_reader<'a>(message: &Cow<'a, Value>) -> Cow<'a, Value> {
    const MARKER: &str = "[UNTRUSTED_CONTEXT_ARCHIVE]";
    const OFFERED: &str = "\"read_tool\":\"context_archive_read\"";
    match message["content"].as_str() {
        Some(text)
            if message["role"] == "user" && text.starts_with(MARKER) && text.contains(OFFERED) =>
        {
            let mut patched = message.clone().into_owned();
            patched["content"] = text.replacen(OFFERED, "\"read_tool\":null", 1).into();
            Cow::Owned(patched)
        }
        _ => message.clone(),
    }
}

/// Estimated tokens for the tool definitions that ride along with a request but
/// are not messages. Same heuristic as message text (Unchain P0 rule).
pub(crate) fn tool_overhead(definitions: &[Value]) -> Result<u64, ContextError> {
    if definitions.is_empty() {
        return Ok(0);
    }
    Ok(estimate_context_tokens(&[json!({"tools": definitions})])?.total_tokens)
}

/// Input tokens one request may use: the provider window minus the output we
/// ask for and the transport margin.
pub(crate) fn input_budget(budget: &ContextBudget) -> u64 {
    u64::from(budget.available_input_tokens)
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Null => Some(""),
        _ => None,
    }
}

fn call(value: &Value) -> Option<ToolCall> {
    let object = value.as_object()?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "id" | "type" | "function"))
        || object.get("type").is_some_and(|kind| kind != "function")
    {
        return None;
    }
    let function = object.get("function")?.as_object()?;
    if function
        .keys()
        .any(|key| !matches!(key.as_str(), "name" | "arguments"))
    {
        return None;
    }
    Some(ToolCall {
        call_id: object
            .get("id")?
            .as_str()
            .filter(|id| !id.is_empty())?
            .into(),
        fn_name: function.get("name")?.as_str()?.into(),
        fn_arguments: function.get("arguments")?.clone(),
        thought_signatures: None,
    })
}

/// Converts one canonical message. `None` means the shape is outside the closed set.
fn message(value: &Value) -> Option<ChatMessage> {
    let object = value.as_object()?;
    let role = object.get("role")?.as_str()?;
    let allowed: &[&str] = match role {
        "system" | "user" => &["role", "content"],
        "assistant" => &["role", "content", "tool_calls"],
        "tool" => &["role", "tool_call_id", "content"],
        _ => return None,
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    let content = text(object.get("content").unwrap_or(&Value::Null))?;
    match role {
        "system" => Some(ChatMessage::system(content)),
        "user" => (!content.is_empty()).then(|| ChatMessage::user(content)),
        "assistant" => {
            let calls = match object.get("tool_calls") {
                None => Vec::new(),
                Some(Value::Array(calls)) if !calls.is_empty() => {
                    calls.iter().map(call).collect::<Option<Vec<_>>>()?
                }
                Some(_) => return None,
            };
            if calls.is_empty() {
                return (!content.is_empty()).then(|| ChatMessage::assistant(content));
            }
            let mut parts = if content.is_empty() {
                MessageContent::from_tool_calls(Vec::new())
            } else {
                MessageContent::from_text(content)
            };
            for call in calls {
                parts.push(call);
            }
            Some(ChatMessage::assistant(parts))
        }
        "tool" => {
            let id = object
                .get("tool_call_id")?
                .as_str()
                .filter(|id| !id.is_empty())?;
            Some(ToolResponse::new(id, content).into())
        }
        _ => None,
    }
}

/// Every tool call in the history has exactly one later result and every result
/// answers an earlier call. A transcript from `RunReport` always satisfies this;
/// a dangling call would make the next request ambiguous for the provider.
pub(crate) fn settled(history: &[Value]) -> bool {
    let mut open = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    for value in history {
        if message(value).is_none() {
            return false;
        }
        if let Some(calls) = value.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let Some(id) = call.get("id").and_then(Value::as_str) else {
                    return false;
                };
                if !seen.insert(id) || !open.insert(id) {
                    return false;
                }
            }
        }
        if value["role"] == "tool" {
            let Some(id) = value.get("tool_call_id").and_then(Value::as_str) else {
                return false;
            };
            if !open.remove(id) {
                return false;
            }
        }
    }
    open.is_empty()
}

/// Converts a planned view. Fails closed on any unsupported shape.
pub(crate) fn to_chat(view: &[Cow<'_, Value>]) -> Option<Vec<ChatMessage>> {
    view.iter().map(|value| message(value)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_set_rejects_unknown_shapes() {
        for value in [
            json!({"role": "user", "content": "hi", "name": "x"}),
            json!({"role": "user", "content": [{"type": "text", "text": "hi"}]}),
            json!({"role": "user", "content": ""}),
            json!({"role": "developer", "content": "x"}),
            json!({"role": "tool", "content": "x"}),
            json!({"role": "assistant", "content": "", "tool_calls": []}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "", "function": {"name": "f", "arguments": {}}}]}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "a", "type": "custom", "function": {"name": "f", "arguments": {}}}]}),
            json!({"type": "function_call", "call_id": "a"}),
        ] {
            assert!(message(&value).is_none(), "{value}");
        }
    }

    #[test]
    fn canonical_messages_round_trip_the_supported_shapes() {
        let call = ToolCall {
            call_id: "c1".into(),
            fn_name: "sha256_text".into(),
            fn_arguments: json!({"text": "x"}),
            thought_signatures: None,
        };
        for value in [
            user("hi"),
            assistant("done", &[]),
            assistant("", &[&call]),
            assistant("checking", &[&call]),
            tool_result("c1", "digest"),
            json!({"role": "system", "content": "be brief"}),
        ] {
            assert!(message(&value).is_some(), "{value}");
        }
    }

    #[test]
    fn history_must_settle_every_call_once() {
        let call = ToolCall {
            call_id: "c1".into(),
            fn_name: "sha256_text".into(),
            fn_arguments: json!({"text": "x"}),
            thought_signatures: None,
        };
        let ask = user("hash x");
        let proposal = assistant("", &[&call]);
        let result = tool_result("c1", "d");
        assert!(settled(&[]));
        assert!(settled(&[ask.clone(), proposal.clone(), result.clone()]));
        assert!(!settled(&[ask.clone(), proposal.clone()]));
        assert!(!settled(&[ask.clone(), result.clone()]));
        assert!(!settled(&[
            ask.clone(),
            proposal.clone(),
            result.clone(),
            result.clone()
        ]));
        assert!(!settled(&[
            ask,
            proposal.clone(),
            result.clone(),
            proposal,
            result
        ]));
    }
}
