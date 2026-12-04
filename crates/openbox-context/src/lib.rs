//! Deterministic context budgeting, turn-safe trim and snapshot-scoped evidence.
mod budget;
mod exchanges;
mod json;

use std::{borrow::Cow, sync::LazyLock};

use serde::Serialize;
use serde_json::{Value, json};

pub use budget::{
    ContextBudget, ContextTokenEstimate, cost_within, estimate_context_tokens,
    resolve_context_budget,
};

use budget::Cost;
use exchanges::{Position, Trace, is_human_user, is_instruction};
use json::{canonical, sha256, source_digest};

const MARKER: &str = "[UNTRUSTED_CONTEXT_ARCHIVE]";
const DUMMY_DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
static TRIM_POLICY: LazyLock<String> = LazyLock::new(|| {
    sha256(canonical(&json!({
        "mode": "trim", "summary_key": "trim.v1", "summary_reserve_tokens": 0,
        "source_ids": "content-position-v1", "prompt": "",
    })))
});

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ContextError {
    #[error("no legal context view fits the input budget")]
    BudgetExceeded,
    #[error("history is not canonical JSON context")]
    InvalidHistory,
    #[error("source history exceeds the byte limit")]
    HistoryTooLarge,
    #[error("history contains a derived view or tool-result preview")]
    ProjectedSource,
    #[error("tool item has a missing or ambiguous call identity, or the wrong shape")]
    InvalidToolLink,
    #[error("unknown archive source reference")]
    UnknownSource,
    #[error("invalid evidence page bounds")]
    InvalidPage,
}

#[derive(Debug)]
pub struct Trimmed<'a> {
    messages: Vec<Cow<'a, Value>>,
    estimate: ContextTokenEstimate,
    archive: Option<Archive<'a>>,
}

impl<'a> Trimmed<'a> {
    pub fn messages(&self) -> &[Cow<'a, Value>] {
        &self.messages
    }
    pub fn estimate(&self) -> ContextTokenEstimate {
        self.estimate
    }
    pub fn archive(&self) -> Option<&Archive<'a>> {
        self.archive.as_ref()
    }
}

#[derive(Debug)]
pub struct Archive<'a> {
    id: String,
    source_sha: String,
    messages: Vec<&'a Value>,
    tool_chain: Vec<ToolExchange<'a>>,
}

#[derive(Debug, Serialize)]
pub struct ToolExchange<'a> {
    pub call_id: &'a str,
    pub call_source_ids: [String; 1],
    pub result_source_ids: [String; 1],
}

#[derive(Debug, Serialize)]
pub struct EvidencePage<'a> {
    pub schema: &'static str,
    pub archive_id: &'a str,
    pub source_id: &'a str,
    pub offset: usize,
    pub total_chars: usize,
    pub next_offset: Option<usize>,
    pub sha256: String,
    pub text: String,
    pub message: Option<&'a Value>,
}

impl<'a> Archive<'a> {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn tool_chain(&self) -> &[ToolExchange<'a>] {
        &self.tool_chain
    }
    pub fn source_id(&self, index: usize) -> Option<String> {
        self.messages
            .get(index)
            .map(|_| source_id(&self.source_sha, index))
    }

    pub fn read(&self, id: &str) -> Result<&'a Value, ContextError> {
        let (_, index) = id.rsplit_once('-').ok_or(ContextError::UnknownSource)?;
        let index = index
            .parse::<usize>()
            .map_err(|_| ContextError::UnknownSource)?;
        if self.source_id(index).as_deref() != Some(id) {
            return Err(ContextError::UnknownSource);
        }
        Ok(self.messages[index])
    }

    /// Offsets count Unicode scalars. The digest covers the full canonical source.
    pub fn page<'p>(
        &'p self,
        id: &'p str,
        offset: usize,
        limit: usize,
    ) -> Result<EvidencePage<'p>, ContextError> {
        if !(1..=4096).contains(&limit) {
            return Err(ContextError::InvalidPage);
        }
        let original = self.read(id)?;
        let full = canonical(original);
        let total = full.chars().count();
        if offset > total {
            return Err(ContextError::InvalidPage);
        }
        let end = total.min(offset.saturating_add(limit));
        let text = full.chars().skip(offset).take(end - offset).collect();
        Ok(EvidencePage {
            schema: "unchain.compression_read_page.v1",
            archive_id: &self.id,
            source_id: id,
            offset,
            total_chars: total,
            next_offset: (end < total).then_some(end),
            sha256: sha256(&full),
            text,
            message: (offset == 0 && end == total).then_some(original),
        })
    }
}

fn source_id(sha: &str, index: usize) -> String {
    format!("message-{}-{index}", &sha[..16])
}

fn marker(id: &str, source_sha: &str, source_count: usize) -> Value {
    let metadata = json!({
        "archive_id": id, "source_sha256": source_sha, "source_count": source_count,
        "tool_chain_ref": format!("{id}#tool_chain"), "read_tool": "context_archive_read", "summary": null,
    });
    json!({"role": "user", "content": format!("{MARKER}\n{}", canonical(&metadata))})
}

struct Entry<'a> {
    source_index: usize,
    message: &'a Value,
    cost: Cost,
}

/// Plan one model view from the complete canonical history. The result borrows
/// the source, so a referenced original cannot be mutated or evicted while the
/// view is held.
pub fn trim(
    messages: &[Value],
    max_input_tokens: u64,
    fixed_overhead_tokens: u64,
) -> Result<Trimmed<'_>, ContextError> {
    let budget = max_input_tokens
        .checked_sub(fixed_overhead_tokens)
        .ok_or(ContextError::BudgetExceeded)?;
    let mut trace = Trace::default();
    let mut original_cost = Cost::default();
    let mut fixed = Cost::default();
    let mut turn_offsets = Vec::new();
    let mut ordinary = Vec::new();
    for (source_index, message) in messages.iter().enumerate() {
        if message["content"]
            .as_str()
            .is_some_and(|text| text.starts_with(MARKER))
        {
            return Err(ContextError::ProjectedSource);
        }
        let cost = Cost::message(message)?;
        original_cost = original_cost + cost;
        if original_cost.framed_bytes() > MAX_SOURCE_BYTES {
            return Err(ContextError::HistoryTooLarge);
        }
        if is_instruction(message) {
            trace.record(message, None)?;
            fixed = fixed + cost;
        } else {
            if turn_offsets.is_empty() || is_human_user(message) {
                turn_offsets.push(ordinary.len());
            }
            trace.record(
                message,
                Some(Position {
                    turn: turn_offsets.len() - 1,
                    index: ordinary.len(),
                }),
            )?;
            ordinary.push(Entry {
                source_index,
                message,
                cost,
            });
        }
    }
    let before = original_cost.estimate();
    if before.total_tokens <= budget {
        return Ok(Trimmed {
            messages: messages.iter().map(Cow::Borrowed).collect(),
            estimate: before,
            archive: None,
        });
    }

    let legal = trace.legal_cutoffs(turn_offsets.len());
    let mut suffix = vec![Cost::default(); ordinary.len() + 1];
    for index in (0..ordinary.len()).rev() {
        suffix[index] = suffix[index + 1] + ordinary[index].cost;
    }
    let first_possible = legal.partition_point(|&turn| {
        (fixed + suffix[turn_offsets[turn]]).estimate().total_tokens > budget
    });

    // Only the bare suffix is used for the binary search. The marker's exact
    // cost also depends on the number of removed messages.
    let mut choice = None;
    for &turn in &legal[first_possible..] {
        let cutoff = turn_offsets[turn];
        let template = marker(DUMMY_DIGEST, DUMMY_DIGEST, cutoff);
        let estimate = (fixed + suffix[cutoff] + Cost::message(&template)?).estimate();
        if estimate.total_tokens <= budget {
            choice = Some(cutoff);
            break;
        }
    }
    let cutoff = choice.ok_or(ContextError::BudgetExceeded)?;

    let archived: Vec<_> = ordinary[..cutoff]
        .iter()
        .map(|entry| entry.message)
        .collect();
    let source_sha = source_digest(&archived);
    let id = sha256(canonical(
        &json!({"source_sha256": source_sha, "policy_sha256": *TRIM_POLICY}),
    ));
    let exact_marker = marker(&id, &source_sha, archived.len());
    let estimate = (fixed + suffix[cutoff] + Cost::message(&exact_marker)?).estimate();
    if estimate.total_tokens > budget {
        return Err(ContextError::BudgetExceeded);
    }
    let mut marker = Some(exact_marker);
    let mut output = Vec::new();
    let first_kept = ordinary[cutoff].source_index;
    for (index, message) in messages.iter().enumerate() {
        if is_instruction(message) {
            output.push(Cow::Borrowed(message));
        } else if index >= first_kept {
            if let Some(marker) = marker.take() {
                output.push(Cow::Owned(marker));
            }
            output.push(Cow::Borrowed(message));
        }
    }
    let tool_chain = trace
        .links
        .into_iter()
        .filter_map(|link| {
            let (call, result) = (link.call?, link.result?);
            (call.index < cutoff && result.index < cutoff).then(|| ToolExchange {
                call_id: link.id,
                call_source_ids: [source_id(&source_sha, call.index)],
                result_source_ids: [source_id(&source_sha, result.index)],
            })
        })
        .collect();
    Ok(Trimmed {
        messages: output,
        estimate,
        archive: Some(Archive {
            id,
            source_sha,
            messages: archived,
            tool_chain,
        }),
    })
}
