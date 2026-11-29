//! Built-in SHA-256 Tool for UTF-8 text. It performs no external I/O.

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{EffectReceipt, Execution, ExecutionError, Intent, InvocationId, Source};

pub const NAME: &str = "sha256_text";
pub const RESOURCE: &str = "inline_text";
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
// Allow the full decoded limit even when every byte uses a JSON Unicode escape.
const MAX_JSON_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    text: String,
}

/// Validate a closed JSON object and freeze its decoded UTF-8 bytes for approval.
/// The host supplies an authenticated source and the ability to solicit approval.
pub fn submit(
    execution: &mut Execution,
    source: Source,
    arguments: &str,
    can_interact: bool,
) -> Result<InvocationId, ExecutionError> {
    if arguments.len() > MAX_JSON_BYTES || !arguments.trim_start().starts_with('{') {
        return Err(ExecutionError::InvalidInput);
    }
    let arguments: Arguments =
        serde_json::from_str(arguments).map_err(|_| ExecutionError::InvalidInput)?;
    if arguments.text.len() > MAX_TEXT_BYTES {
        return Err(ExecutionError::InvalidInput);
    }

    let intent = Intent {
        capability: NAME.into(),
        resource: RESOURCE.into(),
        arguments: arguments.text.into_bytes(),
    };
    execution.submit(source, intent, can_interact)
}

/// Claim and settle a ready invocation. The receipt contains lowercase hex ASCII.
pub fn dispatch(execution: &mut Execution, id: InvocationId) -> Result<(), ExecutionError> {
    let intent = &execution.get(id).ok_or(ExecutionError::NotFound)?.intent;
    if intent.capability != NAME
        || intent.resource != RESOURCE
        || intent.arguments.len() > MAX_TEXT_BYTES
        || std::str::from_utf8(&intent.arguments).is_err()
    {
        return Err(ExecutionError::InvalidInput);
    }

    let permit = execution.claim_dispatch(id)?;
    let digest = Sha256::digest(&permit.intent().arguments);
    let receipt = EffectReceipt::Applied(format!("{digest:x}").into_bytes());
    execution.record_receipt(&permit, receipt)
}
