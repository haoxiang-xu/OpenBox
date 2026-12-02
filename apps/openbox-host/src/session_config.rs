use serde_json::{Value, json};
pub(crate) fn reasoning_option(value: &Value) -> Option<Value> {
    let options = value.get("configOptions")?.as_array()?;
    let mut found = options
        .iter()
        .filter(|v| v["category"] == "thought_level" && v["type"] == "select");
    let entry = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let id = entry["id"]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 256)?;
    let raw = entry["options"].as_array()?;
    if raw.is_empty() || raw.len() > 100 {
        return None;
    }
    let mut result: Vec<Value> = vec![];
    for item in raw {
        let v = item["value"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256)?;
        let n = item["name"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256)?;
        if result.iter().any(|i| i["value"] == v) {
            return None;
        }
        result.push(json!({"value":v,"name":n}));
    }
    let current = entry["currentValue"]
        .as_str()
        .filter(|v| result.iter().any(|i| i["value"] == *v))?;
    Some(json!({"id":id,"current_value":current,"options":result}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reasoning_options_are_native_unique_and_current() {
        let value = json!({"configOptions":[{"id":"effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"high","name":"High"},{"value":"low","name":"Low"}]}]});
        assert_eq!(
            reasoning_option(&value),
            Some(
                json!({"id":"effort","current_value":"high","options":[{"value":"high","name":"High"},{"value":"low","name":"Low"}]})
            )
        );
        let mut bad = value.clone();
        bad["configOptions"][0]["currentValue"] = json!("obsolete");
        assert!(reasoning_option(&bad).is_none());
        let mut bad = value.clone();
        bad["configOptions"][0]["options"][1]["value"] = json!("high");
        assert!(reasoning_option(&bad).is_none());
        let mut bad = value.clone();
        bad["configOptions"]
            .as_array_mut()
            .unwrap()
            .push(value["configOptions"][0].clone());
        assert!(reasoning_option(&bad).is_none());
    }
}
