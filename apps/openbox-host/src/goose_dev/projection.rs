//! Builder Agent → ephemeral Goose recipe (BC-051, SEQ-047; ADR-0007 §1–§2,
//! recipe-compatibility.md §4). Dev experiment only.
//!
//! Input: a saved `schema_version: 1` Agent document exactly as PuPu's store
//! holds it, the PuPu-store engine binding record (`pupu.goose_dev.engine_binding.v1`)
//! and the run inputs. The Host recomputes the document digest (PuPu's store
//! digest: canonical JSON, keys sorted, no ASCII escaping) and refuses before any
//! dispatch with a typed code when the document is not a plain single-Agent
//! definition the dev experiment supports. Nothing is rewritten in the document;
//! the projection is built per run and never stored as a Goose recipe file.
//!
//! Semantics kept from the Unchain kernel runtime (unchain 4566816,
//! skeleton/kernel_runtime.py): the system prompt is the kernel prompt with
//! `{{#input.NAME#}}` replaced by the resolved input; the task message is the
//! canonical JSON of all resolved inputs.

use super::adapter::{GOOSE_BINARY_SHA256, GOOSE_VERSION, PROVIDER_ALLOWLIST, Refusal};
use super::canon::{canonical, sha256_hex, value_sha256};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};

pub const BINDING_SCHEMA: &str = "pupu.goose_dev.engine_binding.v1";

#[derive(Debug, Clone)]
pub struct Projection {
    /// The recipe as sent, with the gateway credential.
    pub recipe: Value,
    /// URL-safe base64 (no padding) of the recipe JSON: Goose's `recipeDeeplink`.
    pub deeplink: String,
    /// SHA-256 of the canonical recipe with the gateway credential redacted, so
    /// the digest is stable across binding generations.
    pub projection_sha256: String,
    pub task: String,
    /// The kernel prompt with inputs substituted; installed as session
    /// instructions after `session/new`, never part of the recipe.
    pub system_prompt: String,
    pub tools: Vec<String>,
    pub max_tokens: u64,
    pub context_limit: u64,
    pub provider: String,
    pub model: String,
    pub document_sha256: String,
}

fn refuse(code: &str, detail: impl Into<String>) -> Refusal {
    Refusal {
        code: code.into(),
        detail: detail.into(),
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

/// Resolve one input binding value against the run inputs (Start outputs).
/// Returns `None` when the value is missing.
fn resolve(expr: &Value, inputs: &Value) -> Result<Option<Value>, Refusal> {
    match s(expr, "kind") {
        "literal" => Ok(Some(expr["value"].clone())),
        "ref" => {
            if s(expr, "node_id") != "start" {
                return Err(refuse(
                    "unsupported_node",
                    "input reference to a node other than Start",
                ));
            }
            let mut cur = inputs;
            for p in expr["path"].as_array().cloned().unwrap_or_default() {
                cur = match &p {
                    Value::String(k) => match cur.get(k) {
                        Some(v) => v,
                        None => return Ok(None),
                    },
                    Value::Number(n) => match n.as_u64().and_then(|i| cur.get(i as usize)) {
                        Some(v) => v,
                        None => return Ok(None),
                    },
                    _ => return Ok(None),
                };
            }
            Ok(Some(cur.clone()))
        }
        "first_present" => {
            for v in expr["values"].as_array().cloned().unwrap_or_default() {
                if let Some(x) = resolve(&v, inputs)? {
                    return Ok(Some(x));
                }
            }
            Ok(None)
        }
        other => Err(refuse(
            "unsupported_node",
            format!("input expression kind {other}"),
        )),
    }
}

fn render_prompt(template: &str, resolved: &Map<String, Value>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find("{{#input.") {
        let after = &rest[i + 9..];
        match after.find("#}}") {
            Some(j) if !after[..j].contains('#') && !after[..j].contains('}') && j > 0 => {
                out.push_str(&rest[..i]);
                let name = &after[..j];
                match resolved.get(name) {
                    Some(Value::String(v)) => out.push_str(v),
                    Some(Value::Null) | None => {}
                    Some(other) => out.push_str(&python_str(other)),
                }
                rest = &after[j + 3..];
            }
            _ => {
                out.push_str(&rest[..i + 9]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `str(value)` of the Python runtime for non-string inputs is not JSON; the
/// dev projection uses canonical JSON and records the difference.
fn python_str(v: &Value) -> String {
    canonical(v)
}

/// Fixed recipe text. Goose renders the recipe as a template (minijinja), so no
/// definition or user text is ever put into it: the kernel prompt is installed
/// after `session/new` through `_goose/unstable/session/system-prompt/set`
/// (append mode), and the task goes in `session/prompt`; neither is rendered.
pub const RECIPE_TITLE: &str = "PuPu Builder dev run";
pub const RECIPE_DESCRIPTION: &str = "Ephemeral projection of a saved PuPu Builder Agent";
pub const RECIPE_INSTRUCTIONS: &str =
    "Follow the additional instructions set for this session and complete the user's task.";
/// The key the kernel prompt is appended under (one per session).
pub const SYSTEM_PROMPT_KEY: &str = "pupu-kernel-prompt";

/// Any string anywhere in the recipe that minijinja would treat as template
/// syntax. After the fixed text above, only Host-checked values remain
/// (provider, model, tool names, gateway URI and the kernel's `json_schema`);
/// one of them carrying template syntax is refused, never rendered.
fn template_syntax(v: &Value) -> Option<String> {
    match v {
        Value::String(t) => ["{{", "{%", "{#", "}}", "%}", "#}"]
            .iter()
            .any(|m| t.contains(m))
            .then(|| t.chars().take(80).collect()),
        Value::Array(a) => a.iter().find_map(template_syntax),
        Value::Object(m) => m.iter().find_map(|(k, v)| {
            template_syntax(&Value::String(k.clone())).or_else(|| template_syntax(v))
        }),
        _ => None,
    }
}

pub struct ProjectionInput<'a> {
    pub resource_id: &'a str,
    pub definition_digest: &'a str,
    pub document: &'a Value,
    pub engine_binding: Option<&'a Value>,
    pub inputs: &'a Value,
    /// The gateway's tools as (toolkit ID, tool name): a pool's tool matches only
    /// when both are equal, so a same-named tool of another toolkit (for
    /// example a user MCP server's `write`) is never served by OpenBox's.
    pub gateway_tools: &'a [(String, String)],
    pub gateway_url: &'a str,
    pub gateway_authorization: &'a str,
}

pub fn project(p: &ProjectionInput<'_>) -> Result<Projection, Refusal> {
    let doc = p.document;
    let document_sha256 = sha256_hex(canonical(doc).as_bytes());
    if doc["schema_version"] != 1 || s(doc, "kind") != "agent" || s(doc, "id") != p.resource_id {
        return Err(refuse(
            "unsupported_node",
            "not a schema_version 1 Agent document for this resource",
        ));
    }
    if document_sha256 != p.definition_digest {
        return Err(refuse(
            "engine_binding_stale",
            "document digest differs from definition_digest",
        ));
    }
    let Some(b) = p.engine_binding else {
        return Err(refuse(
            "engine_binding_missing",
            "no Goose engine binding for this draft",
        ));
    };
    if s(b, "schema") != BINDING_SCHEMA
        || s(b, "engine") != "goose"
        || s(b, "resource_id") != p.resource_id
    {
        return Err(refuse(
            "engine_binding_missing",
            "engine binding is not a Goose binding for this resource",
        ));
    }
    if s(b, "draft_digest") != document_sha256 {
        return Err(refuse(
            "engine_binding_stale",
            "engine binding was written for another draft",
        ));
    }
    if s(&b["goose_artifact"], "version") != GOOSE_VERSION
        || s(&b["goose_artifact"], "binary_sha256") != GOOSE_BINARY_SHA256
    {
        return Err(refuse(
            "goose_digest_mismatch",
            "engine binding names another Goose artifact",
        ));
    }
    let nodes = doc["nodes"].as_array().cloned().unwrap_or_default();
    let mut agents = vec![];
    let mut pools = vec![];
    for n in &nodes {
        match s(n, "type") {
            "start" | "end" => {}
            "agent" => agents.push(n.clone()),
            "toolkit_pool" => pools.push(n.clone()),
            "subagent_pool" => return Err(refuse("subagent_pool_unsupported", s(n, "id"))),
            "hooks_pool" => return Err(refuse("hooks_pool_unsupported", s(n, "id"))),
            other => return Err(refuse("unsupported_node", other.to_owned())),
        }
    }
    if agents.len() != 1 {
        return Err(refuse(
            "multiple_agent_nodes",
            format!("{} Agent nodes", agents.len()),
        ));
    }
    let agent = &agents[0]["config"];
    let Some(kernel) = agent.get("kernel") else {
        return Err(refuse(
            "kernel_not_upgraded",
            "Agent node has no configured kernel",
        ));
    };
    let profile = &kernel["profile"];
    let provider = s(profile, "provider").to_owned();
    if !PROVIDER_ALLOWLIST.contains(&provider.as_str()) {
        return Err(refuse("provider_not_allowlisted", provider));
    }
    if s(b, "provider") != provider {
        return Err(refuse(
            "engine_binding_stale",
            "engine binding names another provider",
        ));
    }
    let output_tokens = kernel["output_tokens"].as_u64().unwrap_or(0);
    let context_window = profile["context_window"].as_u64().unwrap_or(0);
    let output_limit = profile["output_limit"].as_u64().unwrap_or(0);
    if output_tokens == 0 || output_tokens > output_limit || output_tokens >= context_window {
        return Err(refuse(
            "budget_not_preservable",
            format!(
                "output_tokens {output_tokens}, output_limit {output_limit}, context_window {context_window}"
            ),
        ));
    }
    let mut resolved = Map::new();
    for row in agent["execution"]["inputs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let name = s(&row, "name").to_owned();
        let value = resolve(&row["value"], p.inputs)?;
        let missing = s(&row, "missing");
        let value = match (value, missing) {
            (Some(v), _) => v,
            (None, "null") => Value::Null,
            (None, "default") => row["default"].clone(),
            (None, _) if name == "context" => {
                return Err(refuse(
                    "context_required",
                    "a required context input has no Goose equivalent",
                ));
            }
            (None, _) => {
                return Err(refuse(
                    "unsupported_node",
                    format!("required input {name} is missing"),
                ));
            }
        };
        if name == "context" && missing == "error" {
            return Err(refuse(
                "context_required",
                "a required context input has no Goose equivalent",
            ));
        }
        if matches!(name.as_str(), "images" | "files")
            && !(value.is_null() || value.as_array().is_some_and(Vec::is_empty))
        {
            return Err(refuse("attachments_unsupported", name));
        }
        resolved.insert(name, value);
    }
    let mut tools: Vec<String> = vec![];
    let mut missing: Vec<String> = vec![];
    for pool in &pools {
        for tk in pool["config"]["toolkits"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            let toolkit = s(&tk, "id").to_owned();
            for t in tk["enabled_tools"].as_array().cloned().unwrap_or_default() {
                let Some(t) = t.as_str() else { continue };
                let served = p.gateway_tools.iter().any(|(k, n)| *k == toolkit && n == t);
                if !served {
                    missing.push(format!("{toolkit}/{t}"));
                } else if !tools.iter().any(|x| x == t) {
                    tools.push(t.to_owned());
                }
            }
        }
    }
    if !missing.is_empty() {
        return Err(refuse("tool_unavailable", missing.join(", ")));
    }
    tools.sort();
    let system_prompt = render_prompt(s(kernel, "prompt"), &resolved);
    let task = canonical(&Value::Object(resolved));
    let mut settings = json!({"goose_provider": provider, "goose_model": s(profile, "model")});
    if let Some(m) = kernel["max_iterations"].as_u64() {
        settings["max_turns"] = json!(m);
    }
    let mut recipe = json!({
        "version": "1.0.0",
        "title": RECIPE_TITLE,
        "description": RECIPE_DESCRIPTION,
        "instructions": RECIPE_INSTRUCTIONS,
        "extensions": [{
            "type": "streamable_http", "name": "openbox", "description": "OpenBox gateway",
            "uri": p.gateway_url, "headers": {"Authorization": p.gateway_authorization},
            "timeout": 1800, "available_tools": tools,
        }],
        "settings": settings,
    });
    if !kernel["json_schema"].is_null() {
        recipe["response"] = json!({"json_schema": kernel["json_schema"]});
    }
    if let Some(found) = template_syntax(&recipe) {
        return Err(refuse(
            "template_syntax_unsupported",
            format!("a value Goose would render as a template: {found}"),
        ));
    }
    let mut redacted = recipe.clone();
    redacted["extensions"][0]["headers"]["Authorization"] = json!("<gateway token>");
    redacted["extensions"][0]["uri"] = json!("<gateway endpoint>");
    let deeplink = URL_SAFE_NO_PAD.encode(recipe.to_string());
    Ok(Projection {
        projection_sha256: value_sha256(&redacted),
        recipe,
        deeplink,
        task,
        system_prompt,
        tools,
        max_tokens: output_tokens,
        context_limit: context_window,
        provider,
        model: s(profile, "model").to_owned(),
        document_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Documents produced by PuPu's own code (see fixtures/pupu_builder_store.json
    /// provenance and apps/openbox-host/tests/pupu_builder/).
    fn fixture() -> Value {
        serde_json::from_str(include_str!("fixtures/pupu_builder_store.json")).unwrap()
    }

    fn binding(doc_digest: &str, provider: &str) -> Value {
        json!({"schema": BINDING_SCHEMA, "resource_id": "", "draft_digest": doc_digest, "engine": "goose",
               "goose_artifact": {"version": GOOSE_VERSION, "binary_sha256": GOOSE_BINARY_SHA256}, "provider": provider})
    }

    fn gateway() -> Vec<(String, String)> {
        [
            ("core", "read"),
            ("core", "write"),
            ("openbox.rust", "file_sha256"),
        ]
        .iter()
        .map(|(k, t)| (k.to_string(), t.to_string()))
        .collect()
    }

    fn run(
        variant: &str,
        inputs: Value,
        tweak: impl Fn(&mut Value),
    ) -> Result<Projection, Refusal> {
        let f = fixture();
        let r = &f["results"][variant];
        let doc = &r["document"];
        let digest = r["draft_digest"].as_str().unwrap().to_owned();
        let mut b = binding(&digest, "openai");
        b["resource_id"] = doc["id"].clone();
        tweak(&mut b);
        let tools = gateway();
        project(&ProjectionInput {
            resource_id: doc["id"].as_str().unwrap(),
            definition_digest: &digest,
            document: doc,
            engine_binding: Some(&b),
            inputs: &inputs,
            gateway_tools: &tools,
            gateway_url: "http://127.0.0.1:1/mcp",
            gateway_authorization: "Bearer t",
        })
    }

    #[test]
    fn host_digest_equals_pupu_store_draft_digest() {
        let f = fixture();
        for (variant, r) in f["results"].as_object().unwrap() {
            if r["saved"] == true {
                assert_eq!(
                    sha256_hex(canonical(&r["document"]).as_bytes()),
                    r["draft_digest"].as_str().unwrap(),
                    "{variant}"
                );
            }
        }
    }

    #[test]
    fn copy_agent_projects_to_a_gateway_only_recipe_with_fixed_text() {
        let p = run("copy", json!({"text": "Copy README.md."}), |_| {}).unwrap();
        assert_eq!(p.tools, ["read", "write"]);
        assert_eq!(p.max_tokens, 512);
        assert_eq!(p.context_limit, 1_047_576);
        assert_eq!(p.recipe["settings"]["max_turns"], 12);
        assert_eq!(p.recipe["extensions"].as_array().unwrap().len(), 1);
        for k in [
            "retry",
            "sub_recipes",
            "parameters",
            "response",
            "prompt",
            "activities",
        ] {
            assert!(p.recipe.get(k).is_none(), "{k}");
        }
        assert_eq!(p.recipe["title"], RECIPE_TITLE);
        assert_eq!(p.recipe["instructions"], RECIPE_INSTRUCTIONS);
        assert!(p.system_prompt.ends_with("Task: Copy README.md."));
        assert!(
            !p.recipe.to_string().contains("Copy README.md"),
            "no user text in the recipe"
        );
        assert_eq!(p.task, r#"{"text":"Copy README.md."}"#);
        let decoded = URL_SAFE_NO_PAD.decode(&p.deeplink).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&decoded).unwrap(), p.recipe);
    }

    /// S3 review: input or prompt text that looks like a template never reaches
    /// the recipe, so Goose cannot evaluate it.
    #[test]
    fn template_text_in_prompt_and_inputs_never_enters_the_recipe() {
        let evil = "A {{#}} {{ 7*7 }} {% raw %} B";
        let p = run("template_text", json!({"text": evil}), |_| {}).unwrap();
        assert!(p.system_prompt.contains(evil) && p.system_prompt.contains("{{ not_a_var }}"));
        assert!(p.task.contains("{{ 7*7 }}"));
        let r = p.recipe.to_string();
        assert!(!r.contains("7*7") && !r.contains("not_a_var"));
        assert!(template_syntax(&p.recipe).is_none());
    }

    #[test]
    fn json_schema_becomes_the_recipe_response() {
        let p = run("json_schema", json!({"text": "x"}), |_| {}).unwrap();
        assert_eq!(
            p.recipe["response"]["json_schema"]["required"],
            json!(["sha256"])
        );
    }

    #[test]
    fn template_syntax_left_in_a_recipe_value_is_refused_with_its_own_code() {
        let mut v = json!({"settings": {"goose_model": "gpt-{{ 1 }}"}});
        assert!(template_syntax(&v).is_some());
        v = json!({"response": {"json_schema": {"description": "{% for x in y %}"}}});
        assert!(template_syntax(&v).is_some());
        assert!(template_syntax(&json!({"a": "plain", "b": ["x"]})).is_none());
    }

    #[test]
    fn tools_match_on_toolkit_and_name() {
        let f = run("foreign_toolkit", json!({"text": "x"}), |_| {}).unwrap_err();
        assert_eq!(f.code, "tool_unavailable");
        assert_eq!(f.detail, "mcp.workspace.filesystem/write");
    }

    #[test]
    fn each_refusal_code_from_store_produced_documents() {
        let t = json!({"text": "x"});
        let code = |r: Result<Projection, Refusal>| r.err().map(|e| e.code).unwrap_or_default();
        assert_eq!(
            code(run("no_kernel", t.clone(), |_| {})),
            "kernel_not_upgraded"
        );
        assert_eq!(
            code(run("tool_unavailable", t.clone(), |_| {})),
            "tool_unavailable"
        );
        assert_eq!(
            code(run(
                "context_required",
                json!({"text": "x", "context": "c"}),
                |_| {}
            )),
            "context_required"
        );
        assert_eq!(
            code(run(
                "attachments",
                json!({"text": "x", "images": ["a.png"]}),
                |_| {}
            )),
            "attachments_unsupported"
        );
        assert!(
            run("attachments", json!({"text": "x"}), |_| {}).is_ok(),
            "absent images bind null"
        );
        assert_eq!(
            code(run("subagent_pool", t.clone(), |_| {})),
            "subagent_pool_unsupported"
        );
        assert_eq!(
            code(run("hooks_pool", t.clone(), |_| {})),
            "hooks_pool_unsupported"
        );
        assert_eq!(
            code(run("code_node", t.clone(), |_| {})),
            "unsupported_node"
        );
        assert_eq!(
            code(run("two_agents", t.clone(), |_| {})),
            "multiple_agent_nodes"
        );
        assert_eq!(
            code(run("copy", t.clone(), |b| b["draft_digest"] =
                json!("0".repeat(64)))),
            "engine_binding_stale"
        );
        assert_eq!(
            code(run("copy", t.clone(), |b| b["provider"] = json!("anthropic"))),
            "engine_binding_stale"
        );
        assert_eq!(
            code(run("copy", t.clone(), |b| b["engine"] = json!("unchain"))),
            "engine_binding_missing"
        );
        assert_eq!(
            code(run(
                "copy",
                t.clone(),
                |b| b["goose_artifact"]["binary_sha256"] = json!("0".repeat(64))
            )),
            "goose_digest_mismatch"
        );
        assert_eq!(
            code(run("copy", json!({}), |_| {})),
            "unsupported_node",
            "required text missing"
        );
    }
}
