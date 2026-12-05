//! Canonical JSON bytes and digests.
//!
//! The bytes match Unchain's `checkpoint_event_sha256` canonical form
//! (`json.dumps(sort_keys=True, separators=(",", ":"), ensure_ascii=False)`)
//! for the JSON subset the fixed producer emits (no floats). Key order is
//! sorted explicitly, so the result does not depend on whether a workspace
//! build unifies `serde_json/preserve_order`.

use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write(value, &mut out);
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn digest(value: &Value) -> String {
    sha256_hex(&canonical_bytes(value))
}

/// Length-prefixed digest over a sequence, the same construction as
/// Unchain's `checkpoints._sequence_digest`.
pub fn sequence_digest<'a>(values: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hasher = Sha256::new();
    for v in values {
        hasher.update((v.len() as u64).to_be_bytes());
        hasher.update(v);
    }
    format!("{:x}", hasher.finalize())
}

fn write(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_str(k, out);
                out.push(b':');
                write(&map[k], out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write(v, out);
            }
            out.push(b']');
        }
        Value::String(s) => write_str(s, out),
        other => out.extend_from_slice(other.to_string().as_bytes()),
    }
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    // serde_json's escaping matches Python's ensure_ascii=False output for
    // strings: `"`, `\\`, \b \f \n \r \t and other C0 controls as \u00xx.
    out.extend_from_slice(Value::String(s.to_owned()).to_string().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sorted_compact_and_unescaped_unicode() {
        let v = json!({"b": [1, "é\n\u{1}"], "a": {"z": null, "y": true}});
        assert_eq!(
            String::from_utf8(canonical_bytes(&v)).unwrap(),
            "{\"a\":{\"y\":true,\"z\":null},\"b\":[1,\"é\\n\\u0001\"]}"
        );
    }
}
