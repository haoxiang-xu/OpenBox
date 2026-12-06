//! Canonical JSON (keys sorted at every level, no whitespace) and SHA-256 helpers.
//! `serde_json` in this workspace preserves insertion order, so digests never use
//! `Value::to_string` directly.

use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&m[*k])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn value_sha256(v: &Value) -> String {
    sha256_hex(canonical(v).as_bytes())
}

pub fn random_id() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| std::io::Error::other("randomness unavailable"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_sorts_keys_and_matches_python() {
        // Python: json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        let v = json!({"b": [1, {"d": "é", "c": null}], "a": true});
        assert_eq!(canonical(&v), r#"{"a":true,"b":[1,{"c":null,"d":"é"}]}"#);
    }
}
