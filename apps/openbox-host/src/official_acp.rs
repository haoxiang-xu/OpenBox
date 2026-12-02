//! Explicitly opted-in metadata only. This path never sends session/prompt.
use super::official_auth::wait_for_official_auth;
use super::offline_acp_process::{Inbound, Process, ProcessConfig};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

fn model_metadata(value: &Value) -> (Vec<Value>, Option<String>) {
    let Some(options) = value.get("configOptions").and_then(Value::as_array) else {
        return (vec![], None);
    };
    let models: Vec<_> = options
        .iter()
        .filter(|v| {
            v.get("category").and_then(Value::as_str) == Some("model")
                && v.get("type").and_then(Value::as_str) == Some("select")
        })
        .collect();
    if models.len() != 1 {
        return (vec![], None);
    }
    let model = models[0];
    let Some(entries) = model.get("options").and_then(Value::as_array) else {
        return (vec![], None);
    };
    if entries.len() > 100 {
        return (vec![], None);
    }
    let mut result = Vec::new();
    for entry in entries {
        let (Some(id), Some(name)) = (
            entry.get("value").and_then(Value::as_str),
            entry.get("name").and_then(Value::as_str),
        ) else {
            return (vec![], None);
        };
        if id.is_empty()
            || id.len() > 256
            || name.is_empty()
            || name.len() > 256
            || result.iter().any(|v: &Value| v["id"] == id)
        {
            return (vec![], None);
        }
        result.push(json!({"id":id,"name":name}));
    }
    let current = model
        .get("currentValue")
        .and_then(Value::as_str)
        .filter(|id| result.iter().any(|v| v["id"] == *id))
        .map(str::to_owned);
    (result, current)
}
fn metadata_method(engine: &str, auth: &str) -> Option<&'static str> {
    match (engine, auth) {
        ("codex", "authenticated") => Some("session/options"),
        ("claude", "authenticated") => Some("session/new"),
        _ => None,
    }
}
pub async fn run(args: &[String]) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid official ACP configuration",
        )
    };
    if !(6..=7).contains(&args.len())
        || !matches!(args[2].as_str(), "codex" | "claude")
        || !Path::new(&args[3]).is_absolute()
        || !Path::new(&args[4]).is_absolute()
    {
        return Err(invalid());
    }
    let requested_model = args.get(6).filter(|m| !m.is_empty() && m.len() <= 256);
    if args.len() == 7 && requested_model.is_none() {
        return Err(invalid());
    }
    let node = if args[5] == "-" {
        None
    } else if Path::new(&args[5]).is_absolute() {
        Some(PathBuf::from(&args[5]))
    } else {
        return Err(invalid());
    };
    if (args[2] == "codex") != node.is_some() {
        return Err(invalid());
    }
    let root = PathBuf::from(&args[3]);
    if root.join("engine").exists() || root.join("state.json").exists() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "offline state cannot be used for official ACP",
        ));
    }
    let config = ProcessConfig {
        engine: args[2].clone(),
        private_root: root.clone(),
        assets: PathBuf::from(&args[4]),
        node,
        model_port: 0,
        official: true,
        official_chat: false,
        pupu_chat: false,
        owned_broker: false,
    };
    let (process, mut events) =
        tokio::time::timeout(Duration::from_secs(15), Process::spawn(config))
            .await
            .map_err(|_| io::Error::other("official ACP initialization timed out"))?
            .map_err(|_| io::Error::other("official ACP initialization failed"))?;
    let process = Arc::new(process);
    let responder = process.clone();
    let event_task = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Inbound::Request { id, method, params } = event {
                drop((method, params));
                let _ = responder
                    .respond(id, json!({"outcome":{"outcome":"cancelled"}}))
                    .await;
            } else {
                match event {
                    Inbound::Notification { method, params } => drop((method, params)),
                    Inbound::Closed(reason) => drop(reason),
                    Inbound::Barrier(done) => {
                        let _ = done.send(());
                    }
                    Inbound::Request { .. } => unreachable!(),
                }
            }
        }
    });
    let scratch = tempfile::Builder::new()
        .prefix("metadata-")
        .tempdir_in(&root)?;
    let has_auth = process
        .capabilities
        .pointer("/agentCapabilities/auth/status")
        .is_some_and(Value::is_object);
    let auth = if has_auth {
        match wait_for_official_auth(
            || process.request("auth/status", json!({})),
            Duration::from_secs(15),
            Duration::from_millis(500),
        )
        .await
        {
            Ok(()) => "authenticated",
            Err("OPENBOX_AUTH_REQUIRED") => "unauthenticated",
            Err(_) => "unknown",
        }
    } else {
        "unknown"
    };
    let metadata_request = match if requested_model.is_some() && auth == "authenticated" {
        Some("session/new")
    } else {
        metadata_method(&args[2], auth)
    } {
        Some("session/options") => Some(("session/options", json!({"cwd":scratch.path()}))),
        Some("session/new") => Some((
            "session/new",
            json!({"cwd":scratch.path(),"mcpServers":[],"_meta":{"claudeCode":{"options":{"tools":[],"settingSources":[],"allowDangerouslySkipPermissions":false,"mcpServers":[]}}}}),
        )),
        _ => None,
    };
    let session = if let Some((method, params)) = metadata_request {
        tokio::time::timeout(Duration::from_secs(20), process.request(method, params))
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        None
    };
    let mut inspected = session;
    if let (Some(model), Some(value)) = (requested_model, inspected.as_ref()) {
        let sid = value["sessionId"].as_str().unwrap_or("");
        let configs = value["configOptions"].as_array();
        let matches: Vec<_> = configs
            .into_iter()
            .flatten()
            .filter(|v| {
                v["category"] == "model"
                    && v["type"] == "select"
                    && v["options"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|x| x["value"] == model.as_str()))
            })
            .collect();
        let config = if matches.len() == 1 {
            matches[0]["id"].as_str().filter(|x| !x.is_empty())
        } else {
            None
        };
        inspected = if !sid.is_empty() {
            if let Some(id) = config {
                tokio::time::timeout(
                    Duration::from_secs(20),
                    process.request_metadata_model(sid, id, model),
                )
                .await
                .ok()
                .and_then(Result::ok)
            } else {
                None
            }
        } else {
            None
        };
        if inspected
            .as_ref()
            .is_some_and(|v| model_metadata(v).1.as_deref() != Some(model.as_str()))
        {
            inspected = None;
        }
    }
    let (options, current, metadata_status, reasoning) = match inspected {
        Some(v) => {
            let (options, current) = model_metadata(&v);
            let status = if options.is_empty() {
                "unavailable"
            } else {
                "available"
            };
            let reasoning = if current.is_some() {
                crate::session_config::reasoning_option(&v)
            } else {
                None
            };
            (options, current, status, reasoning)
        }
        None => (vec![], None, "unavailable", None),
    };
    let inspected_model = current.clone();
    let cleanup = process.shutdown().await;
    event_task.abort();
    cleanup.map_err(|_| io::Error::other("official ACP cleanup unconfirmed"))?;
    println!(
        "{}",
        json!({"auth":auth,"model_options":options,"current_model":current,"metadata_status":metadata_status,"inspected_model":inspected_model,"reasoning_option":reasoning})
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_are_gated_by_auth_and_capability() {
        assert_eq!(
            metadata_method("codex", "authenticated"),
            Some("session/options")
        );
        assert_eq!(
            metadata_method("claude", "authenticated"),
            Some("session/new")
        );
        for state in ["unknown", "unauthenticated", "not_required"] {
            assert_eq!(metadata_method("codex", state), None);
            assert_eq!(metadata_method("claude", state), None);
        }
    }
    #[test]
    fn metadata_is_allowlisted_and_rejects_invalid_current() {
        let input = json!({"configOptions":[{"category":"model","type":"select","currentValue":"a","options":[{"value":"a","name":"Alpha","secret":"ignored"}]}],"secret":"ignored"});
        assert_eq!(
            model_metadata(&input),
            (vec![json!({"id":"a","name":"Alpha"})], Some("a".into()))
        );
        let mut bad = input;
        bad["configOptions"][0]["currentValue"] = json!("other");
        assert_eq!(model_metadata(&bad).1, None);
    }
}
