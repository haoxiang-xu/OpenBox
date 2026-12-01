use std::collections::{BTreeSet, HashMap};

use serde_json::Value;

use crate::ContextError;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Position {
    pub turn: usize,
    pub index: usize,
}

pub(crate) struct Link<'a> {
    pub id: &'a str,
    pub call: Option<Position>,
    pub result: Option<Position>,
}

#[derive(Default)]
pub(crate) struct Trace<'a> {
    pub links: Vec<Link<'a>>,
    pending: HashMap<&'a str, usize>,
    completed: BTreeSet<&'a str>,
}

impl<'a> Trace<'a> {
    pub fn record(
        &mut self,
        message: &'a Value,
        position: Option<Position>,
    ) -> Result<(), ContextError> {
        let ids = ids(message)?;
        let Some(position) = position else {
            return if ids.calls.is_empty() && ids.results.is_empty() {
                Ok(())
            } else {
                Err(ContextError::InvalidToolLink)
            };
        };
        for id in ids.calls {
            self.completed.remove(id);
            if self.pending.insert(id, self.links.len()).is_some() {
                return Err(ContextError::InvalidToolLink);
            }
            self.links.push(Link {
                id,
                call: Some(position),
                result: None,
            });
        }
        for id in ids.results {
            if let Some(index) = self.pending.remove(id) {
                self.links[index].result = Some(position);
                self.completed.insert(id);
            } else if self.completed.contains(id) {
                return Err(ContextError::InvalidToolLink);
            } else {
                self.links.push(Link {
                    id,
                    call: None,
                    result: Some(position),
                });
            }
        }
        Ok(())
    }

    /// One sweep computes forbidden cutoffs for overlapping call/result spans.
    pub fn legal_cutoffs(&self, turn_count: usize) -> Vec<usize> {
        let mut spans = vec![0; turn_count];
        let mut retain_from = turn_count;
        for link in &self.links {
            match (link.call, link.result) {
                (Some(call), Some(result)) => {
                    spans[call.turn] = spans[call.turn].max(result.turn);
                }
                (Some(pending), None) | (None, Some(pending)) => {
                    retain_from = retain_from.min(pending.turn);
                }
                (None, None) => unreachable!("a link has at least one side"),
            }
        }
        let mut furthest = 0;
        (1..turn_count)
            .take_while(|cutoff| *cutoff <= retain_from)
            .filter(|cutoff| {
                furthest = furthest.max(spans[*cutoff - 1]);
                *cutoff > furthest
            })
            .collect()
    }
}

#[derive(Default)]
struct Ids<'a> {
    calls: BTreeSet<&'a str>,
    results: BTreeSet<&'a str>,
}

fn add<'a>(
    ids: &mut BTreeSet<&'a str>,
    item: &'a Value,
    keys: &[&str],
) -> Result<(), ContextError> {
    let id = keys
        .iter()
        .find_map(|key| item.get(key)?.as_str().filter(|s| !s.is_empty()))
        .ok_or(ContextError::InvalidToolLink)?;
    if !ids.insert(id) {
        return Err(ContextError::InvalidToolLink);
    }
    Ok(())
}

fn ids(message: &Value) -> Result<Ids<'_>, ContextError> {
    let mut ids = Ids::default();
    let kind = message["type"].as_str().unwrap_or_default();
    let direct_result = matches!(
        kind,
        "function_call_output"
            | "computer_call_output"
            | "tool_result"
            | "custom_tool_call_output"
            | "local_shell_call_output"
            | "mcp_approval_response"
    );
    match kind {
        "function_call"
        | "computer_call"
        | "tool_call"
        | "custom_tool_call"
        | "local_shell_call"
        | "mcp_approval_request" => add(&mut ids.calls, message, &["call_id", "id"])?,
        "function_call_output" | "computer_call_output" | "tool_result" => result(
            &mut ids.results,
            message,
            &["call_id", "tool_call_id"],
            payload(message),
        )?,
        "custom_tool_call_output" | "local_shell_call_output" | "mcp_approval_response" => result(
            &mut ids.results,
            message,
            &["call_id", "approval_request_id"],
            payload(message),
        )?,
        "mcp_call" if !matches!(message["status"].as_str(), Some("completed" | "failed")) => {
            add(&mut ids.calls, message, &["id"])?
        }
        _ => {}
    }

    if message["role"] == "tool" && direct_result {
        // The root object can carry both the provider type and the tool role.
        // Validate the role's identity without counting the same source twice.
        let role_id = ["tool_call_id", "call_id"]
            .iter()
            .find_map(|key| message.get(*key)?.as_str().filter(|id| !id.is_empty()))
            .ok_or(ContextError::InvalidToolLink)?;
        if !ids.results.contains(role_id) {
            return Err(ContextError::InvalidToolLink);
        }
    } else if message["role"] == "tool" {
        result(
            &mut ids.results,
            message,
            &["tool_call_id", "call_id"],
            payload(message),
        )?;
    }
    match &message["tool_calls"] {
        Value::Null => {}
        Value::Array(calls) => {
            for call in calls {
                add(&mut ids.calls, call, &["id", "call_id"])?;
            }
        }
        _ => return Err(ContextError::InvalidToolLink),
    }
    if let Some(content) = message["content"].as_array() {
        for item in content {
            match item["type"].as_str().unwrap_or_default() {
                "tool_use" | "tool_call" => add(&mut ids.calls, item, &["id", "call_id"])?,
                "tool_result" => result(
                    &mut ids.results,
                    item,
                    &["tool_use_id", "call_id"],
                    payload(item),
                )?,
                _ => {}
            }
        }
    }
    if let Some(parts) = message["parts"].as_array() {
        for item in parts {
            if let Some(call) = item.get("function_call") {
                add(&mut ids.calls, call, &["id", "name"])?;
            }
            if let Some(response) = item.get("function_response") {
                result(
                    &mut ids.results,
                    response,
                    &["id", "name"],
                    &response["response"],
                )?;
            }
        }
    }
    Ok(ids)
}

fn payload(item: &Value) -> &Value {
    item.get("content").unwrap_or(&item["output"])
}

fn result<'a>(
    ids: &mut BTreeSet<&'a str>,
    item: &'a Value,
    keys: &[&str],
    value: &Value,
) -> Result<(), ContextError> {
    let projected = match value {
        Value::Array(blocks) => blocks.iter().any(|block| preview(&block["text"])),
        other => preview(other),
    };
    if projected {
        return Err(ContextError::ProjectedSource);
    }
    add(ids, item, keys)
}

fn preview(value: &Value) -> bool {
    fn envelope(value: &Value) -> bool {
        value["compacted"] == true
            && matches!(
                value["reason"].as_str(),
                Some("tool_result_budget" | "mid_run_microcompact" | "tool_history_compaction")
            )
            && ["original_chars", "original_sha1", "preview"]
                .into_iter()
                .all(|key| value.get(key).is_some())
    }
    match value {
        Value::String(text) if text.trim_start().starts_with('{') => {
            serde_json::from_str::<Value>(text).is_ok_and(|parsed| envelope(&parsed))
        }
        other => envelope(other),
    }
}

pub(crate) fn is_instruction(message: &Value) -> bool {
    matches!(message["role"].as_str(), Some("developer" | "system"))
}

pub(crate) fn is_human_user(message: &Value) -> bool {
    let all = |name: &str, predicate: fn(&Value) -> bool| {
        message[name]
            .as_array()
            .is_some_and(|items| !items.is_empty() && items.iter().all(predicate))
    };
    message["role"] == "user"
        && !all("content", |item| item["type"] == "tool_result")
        && !all("parts", |item| item.get("function_response").is_some())
}
