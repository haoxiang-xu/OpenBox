use serde_json::{Value, json};
use std::collections::HashSet;
fn bounded(value: &Value, max: usize) -> Option<&str> {
    value.as_str().filter(|s| s.len() <= max)
}
fn keys(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())))
}
fn secret(value: &Value) -> bool {
    match value {
        Value::Object(o) => o
            .iter()
            .any(|(k, v)| (k == "isSecret" && v == &Value::Bool(true)) || secret(v)),
        Value::Array(a) => a.iter().any(secret),
        _ => false,
    }
}
pub(crate) fn parse_question(
    engine: &str,
    input: &Value,
    id: &str,
    revision: &str,
) -> Result<Value, String> {
    if !matches!(engine, "codex" | "claude")
        || input.to_string().len() > 65536
        || !keys(
            input,
            &[
                "sessionId",
                "toolCallId",
                "mode",
                "message",
                "requestedSchema",
                "_meta",
            ],
        )
        || input["mode"] != "form"
        || secret(input)
    {
        return Err("unsupported question".into());
    }
    let session = bounded(&input["sessionId"], 256)
        .filter(|s| !s.is_empty())
        .ok_or("invalid session")?;
    let call = match input.get("toolCallId") {
        None | Some(Value::Null) => Value::Null,
        Some(v) => json!(
            bounded(v, 256)
                .filter(|s| !s.is_empty())
                .ok_or("invalid call")?
        ),
    };
    let message = bounded(&input["message"], 4096).ok_or("invalid message")?;
    let schema = &input["requestedSchema"];
    if !keys(schema, &["type", "properties", "required"]) || schema["type"] != "object" {
        return Err("unsupported schema".into());
    }
    let properties = schema["properties"]
        .as_object()
        .filter(|p| !p.is_empty() && p.len() <= 32)
        .ok_or("invalid fields")?;
    let required = match schema.get("required") {
        None => vec![],
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|k| properties.contains_key(*k))
                    .ok_or("invalid required")
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err("invalid required".into()),
    };
    if required.iter().copied().collect::<HashSet<_>>().len() != required.len() {
        return Err("duplicate required".into());
    }
    let mut fields = Vec::new();
    for (key, field) in properties {
        if key.is_empty()
            || key.len() > 128
            || !keys(
                field,
                &["type", "title", "description", "oneOf", "items", "_meta"],
            )
        {
            return Err("invalid field".into());
        }
        let title = match field.get("title") {
            None | Some(Value::Null) => "",
            Some(v) => bounded(v, 4096).ok_or("invalid title")?,
        };
        let description = match field.get("description") {
            None | Some(Value::Null) => "",
            Some(v) => bounded(v, 4096).ok_or("invalid description")?,
        };
        let (kind, raw) = match field["type"].as_str() {
            Some("string") => {
                if field.get("oneOf").is_some() {
                    ("single", field.get("oneOf"))
                } else {
                    ("text", None)
                }
            }
            Some("array") => {
                let items = &field["items"];
                if !keys(items, &["anyOf"]) {
                    return Err("invalid items".into());
                }
                ("multi", items.get("anyOf"))
            }
            _ => return Err("unsupported field".into()),
        };
        let mut opts = Vec::new();
        if let Some(raw) = raw {
            let arr = raw
                .as_array()
                .filter(|v| !v.is_empty() && v.len() <= 30)
                .ok_or("invalid options")?;
            for v in arr {
                if !keys(v, &["const", "title", "description", "_meta"]) {
                    return Err("invalid option".into());
                }
                let value = bounded(&v["const"], 4096)
                    .filter(|v| !v.is_empty())
                    .ok_or("invalid value")?;
                let label = match v.get("title") {
                    None => value,
                    Some(v) => bounded(v, 4096).ok_or("invalid label")?,
                };
                let desc = match v.get("description") {
                    None | Some(Value::Null) => "",
                    Some(v) => bounded(v, 4096).ok_or("invalid option description")?,
                };
                if opts.iter().any(|x: &Value| x["value"] == value) {
                    return Err("duplicate option".into());
                }
                opts.push(json!({"value":value,"label":label,"description":desc}));
            }
        }
        let custom = if engine == "claude" {
            key.strip_suffix("_custom")
                .filter(|base| properties.contains_key(*base))
        } else {
            field
                .pointer("/_meta/codex/role")
                .and_then(Value::as_str)
                .filter(|v| *v == "user_note")
                .and_then(|_| {
                    field
                        .pointer("/_meta/codex/questionId")
                        .and_then(Value::as_str)
                })
                .filter(|v| properties.contains_key(*v))
        };
        fields.push(json!({"key":key,"kind":kind,"title":title,"description":description,"required":required.contains(&key.as_str()),"options":opts,"custom_for":custom}));
    }
    Ok(
        json!({"schema":"openbox.question.v1","id":id,"revision":revision,"session_id":session,"tool_call_id":call,"message":message,"fields":fields}),
    )
}
pub(crate) fn validate_answer(
    question: &Value,
    action: &str,
    answers: &Value,
) -> Result<(), String> {
    let map = answers.as_object().ok_or("invalid answers")?;
    if answers.to_string().len() > 65536 {
        return Err("answers too large".into());
    }
    if action == "decline" || action == "cancel" {
        return if map.is_empty() {
            Ok(())
        } else {
            Err("unexpected answers".into())
        };
    }
    if action != "accept" {
        return Err("invalid action".into());
    }
    let fields = question["fields"].as_array().ok_or("invalid question")?;
    if map.keys().any(|k| !fields.iter().any(|f| f["key"] == *k)) {
        return Err("unknown answer".into());
    }
    for field in fields {
        let key = field["key"].as_str().ok_or("invalid field")?;
        let Some(value) = map.get(key) else {
            if field["required"] == true {
                return Err("required answer".into());
            }
            continue;
        };
        let valid_option = |v: &str| {
            field["options"]
                .as_array()
                .is_some_and(|opts| opts.iter().any(|o| o["value"] == v))
        };
        match field["kind"].as_str() {
            Some("text") => {
                if bounded(value, 4096).is_none() {
                    return Err("invalid text".into());
                }
            }
            Some("single") => {
                let v = bounded(value, 4096).ok_or("invalid choice")?;
                if !valid_option(v) {
                    return Err("invalid choice".into());
                }
            }
            Some("multi") => {
                let arr = value
                    .as_array()
                    .filter(|v| v.len() <= 30)
                    .ok_or("invalid choices")?;
                let mut seen = HashSet::new();
                for v in arr {
                    let v = bounded(v, 4096).ok_or("invalid choice")?;
                    if !valid_option(v) || !seen.insert(v) {
                        return Err("invalid choice".into());
                    }
                }
            }
            _ => return Err("invalid field".into()),
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use serde_json::json;
    #[test]
    fn parses_multiple_typed_fields_and_preserves_native_values() {
        let input = json!({"sessionId":"session","toolCallId":"call","mode":"form","message":"Choose","requestedSchema":{"type":"object","required":["question_0"],"properties":{"question_0":{"type":"string","title":"First","oneOf":[{"const":"a","title":"Alpha"}]},"question_1":{"type":"array","title":"Second","items":{"anyOf":[{"const":"b","title":"Beta"}]}},"question_1_custom":{"type":"string","title":"Other"}}}});
        let question = super::parse_question("claude", &input, "question-id", "revision").unwrap();
        assert_eq!(question["fields"].as_array().unwrap().len(), 3);
        assert_eq!(question["fields"][2]["custom_for"], "question_1");
        assert!(
            super::validate_answer(
                &question,
                "accept",
                &json!({"question_0":"a","question_1":["b"],"question_1_custom":"note"})
            )
            .is_ok()
        );
        assert!(
            super::validate_answer(&question, "accept", &json!({"question_0":"wrong"})).is_err()
        );
        assert!(super::validate_answer(&question, "cancel", &json!({"question_0":"a"})).is_err());
    }
    #[test]
    fn validates_required_multi_duplicates_skip_and_cancel() {
        let input = json!({"sessionId":"s","toolCallId":"c","mode":"form","message":"Questions","requestedSchema":{"type":"object","required":["q"],"properties":{"q":{"type":"array","items":{"anyOf":[{"const":"a","title":"A"},{"const":"b","title":"B"}]}},"note":{"type":"string"}}}});
        let q = super::parse_question("codex", &input, "id", "rev").unwrap();
        assert!(super::validate_answer(&q, "accept", &json!({})).is_err());
        assert!(super::validate_answer(&q, "accept", &json!({"q":["a","a"]})).is_err());
        assert!(super::validate_answer(&q, "accept", &json!({"q":["a"],"extra":"x"})).is_err());
        assert!(super::validate_answer(&q, "decline", &json!({})).is_ok());
        assert!(super::validate_answer(&q, "cancel", &json!({})).is_ok());
        assert!(
            super::validate_answer(&q, "accept", &json!({"q":["a","b"],"note":"custom"})).is_ok()
        );
    }
    #[test]
    fn rejects_secrets_url_and_unknown_schema() {
        let base = json!({"sessionId":"s","toolCallId":"c","mode":"form","message":"Q","requestedSchema":{"type":"object","properties":{"q":{"type":"string","_meta":{"codex":{"isSecret":true}}}}}});
        assert!(super::parse_question("codex", &base, "id", "rev").is_err());
        let mut other = base;
        other["mode"] = json!("url");
        assert!(super::parse_question("codex", &other, "id", "rev").is_err());
    }
}
