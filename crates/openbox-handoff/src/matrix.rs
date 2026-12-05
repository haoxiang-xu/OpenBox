//! Target/content capability matrix for B0.
//!
//! Status meanings (`openbox.handoff.capability_matrix.v1`):
//! - `representable`: B0 produces a deterministic preview for this content on
//!   this target. It has NOT been sent to the target; whether the target
//!   consumes it as history is H08-B1 work.
//! - `wire_verified`: the target accepted this exact wire shape on a real,
//!   pinned engine in recorded evidence. It does not claim the target treats
//!   the content as history.
//! - `unsupported`: B0 rejects a selection that contains it.
//! - `unknown`: not investigated; B0 rejects a selection that contains it.

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    CodexAcp,
    ClaudeAcp,
    OpenboxNative,
}

impl Target {
    pub const ALL: [Target; 3] = [Target::CodexAcp, Target::ClaudeAcp, Target::OpenboxNative];

    pub fn id(self) -> &'static str {
        match self {
            Target::CodexAcp => "codex-acp",
            Target::ClaudeAcp => "claude-acp",
            Target::OpenboxNative => "openbox-native",
        }
    }

    pub fn parse(s: &str) -> Option<Target> {
        Target::ALL.into_iter().find(|t| t.id() == s)
    }

    pub fn wire(self) -> &'static str {
        match self {
            Target::CodexAcp | Target::ClaudeAcp => "acp.session_prompt.text_blocks",
            Target::OpenboxNative => "openbox.native.messages.text",
        }
    }

    pub fn pinned(self) -> &'static str {
        match self {
            Target::CodexAcp => "codex-acp 2.12.1 + codex-cli 0.172.0",
            Target::ClaudeAcp => "Claude ACP 0.113.0 + pinned Claude CLI",
            Target::OpenboxNative => "openbox-native (codex/openbox-native-cp41 line)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Representable,
    WireVerified,
    Unsupported,
    Unknown,
}

impl Status {
    pub fn id(self) -> &'static str {
        match self {
            Status::Representable => "representable",
            Status::WireVerified => "wire_verified",
            Status::Unsupported => "unsupported",
            Status::Unknown => "unknown",
        }
    }

    pub fn projectable(self) -> bool {
        matches!(self, Status::Representable | Status::WireVerified)
    }
}

/// Content kinds a selection can contain.
pub const CONTENT_KINDS: [&str; 13] = [
    "framing_text",
    "user_text",
    "assistant_text",
    "tool_exchange",
    "tool_result_out_of_line",
    "tool_unknown_outcome",
    "tool_unfinished",
    "run_interrupted",
    "attachment",
    "interaction",
    "native_tool_replay",
    "execution_authority",
    "secret_handle_text",
];

pub fn status(target: Target, kind: &str) -> Status {
    use Status::*;
    match (target, kind) {
        // AC-056 (OpenBox docs/contracts.md): both pinned ACP CLIs accepted
        // text `session/prompt` blocks over the real wire. That proves the
        // carrier only, not history semantics.
        (Target::CodexAcp | Target::ClaudeAcp, "framing_text") => WireVerified,
        (Target::OpenboxNative, "framing_text") => Representable,
        (
            _,
            "user_text"
            | "assistant_text"
            | "tool_exchange"
            | "tool_result_out_of_line"
            | "tool_unknown_outcome"
            | "tool_unfinished"
            | "run_interrupted",
        ) => Representable,
        // ACP image/resource blocks and native multimodal input were not
        // checked for handoff; B0 rejects them rather than guess.
        (_, "attachment") => Unknown,
        (_, "interaction") => Unknown,
        // Replaying historical calls as native tool_use would bind them to a
        // tool catalog the target never offered; text is the only carrier.
        (_, "native_tool_replay") => Unsupported,
        // Approvals, fences, leases and credentials are never transferred.
        (_, "execution_authority") => Unsupported,
        // Text that names the handle schema is refused, never stripped.
        (_, "secret_handle_text") => Unsupported,
        _ => Unknown,
    }
}

pub fn matrix_json() -> Value {
    let targets: Vec<Value> = Target::ALL
        .iter()
        .map(|t| {
            let cells: serde_json::Map<String, Value> = CONTENT_KINDS
                .iter()
                .map(|k| ((*k).to_owned(), json!(status(*t, k).id())))
                .collect();
            json!({"target": t.id(), "wire": t.wire(), "pinned": t.pinned(), "content": cells})
        })
        .collect();
    json!({
        "schema": "openbox.handoff.capability_matrix.v1",
        "statuses": ["representable", "wire_verified", "unsupported", "unknown"],
        "secret_handles": {
            "withheld": "structured unchain.opaque_secret_handle.v1 objects anywhere in tool arguments and inline results (an object of any other handle schema version is not withheld; its schema text makes the whole selection refused)",
            "refused": "any forwarded text (user, assistant, tool arguments and results at any depth including keys, tool names, call ids, termination reasons, chat id) that contains `unchain.opaque_secret_handle`, checked before clipping (secret_handle_in_text)",
            "never_forwarded": "the producer's partial preview of results above 16,000 bytes",
            "not_implemented": "exact known handle-ID matching in text (optional supplementary defense, deliberately omitted)",
            "not_claimed": "text that names a handle id, label or scope without the schema mark (unknown, transformed or split identifiers, arbitrary labels); plaintext secret values in free text (the producer sanitizer's job); this is not general text DLP. Historical text never carries credential or approval authority into a new binding."
        },
        "wire_verified_evidence": {
            "framing_text": "AC-056: text session/prompt blocks accepted by both pinned ACP CLIs (carrier only, not history semantics)"
        },
        "targets": targets,
    })
}
