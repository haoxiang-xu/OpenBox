"""Run PuPu v0.2.0's real SkeletonResourceStore legacy migration + upgrade on the a1->a2 chain.

Usage: python3 -I upgrade_a1a2.py <unchain src dir> <pupu unchain_runtime/server dir> <empty temp dir>
Temporary SQLite store only; no model, network or app.
"""
import json, sys, tempfile
sys.path[:0] = [sys.argv[1], sys.argv[2]]
from skeleton_resource_store import SkeletonResourceStore

def kernel(path, model):
    return {"path": path, "model_policy": "preserve", "prompt_policy": "preserve", "accept_projection": True,
            "kernel": {"schema_version": 1, "profile": {"id": "author-choice", "provider": "openai", "model": model,
              "protocol": "openai-responses", "endpoint": "https://example.test/v1", "credential_ref": "test.key",
              "context_window": 8192, "output_limit": 2048, "capabilities": {"json_schema": True, "images": False, "files": False}},
              "prompt": "author prompt", "max_iterations": 8, "output_tokens": 512, "history": "root", "overflow": "error", "json_schema": None}}

recipe = {"name": "Graph", "description": "", "model": None, "max_iterations": None,
  "agent": {"prompt_format": "soul", "prompt": ""}, "toolkits": [], "subagent_pool": [], "merge_with_user_selected": False,
  "nodes": [
    {"id": "start", "type": "start", "outputs": [{"name": "text", "type": "string"}]},
    {"id": "a1", "type": "agent", "override": {"prompt": "first {{#start.text#}}"}, "outputs": [{"name": "output", "type": "string"}]},
    {"id": "a2", "type": "agent", "override": {"prompt": "{{#a1.output#}} second"}, "outputs": [{"name": "output", "type": "string"}]},
    {"id": "end", "type": "end"}],
  "edges": [
    {"id": "e1", "kind": "flow", "source_node_id": "start", "source_port_id": "out", "target_node_id": "a1", "target_port_id": "in"},
    {"id": "e2", "kind": "flow", "source_node_id": "a1", "source_port_id": "out", "target_node_id": "a2", "target_port_id": "in"},
    {"id": "e3", "kind": "flow", "source_node_id": "a2", "source_port_id": "out", "target_node_id": "end", "target_port_id": "in"}]}

store = SkeletonResourceStore(sys.argv[3])
status = store.migrate_legacy(source_identity="Graph.recipe", source_scope="user:agent_recipes", source_kind="recipe", source=json.dumps(recipe))
resource = store.get_resource(status["target_id"])
nodes = resource["document"]["nodes"]
request = {"schema": "pupu.skeleton-legacy-upgrade.choices.v1", "toolkits": [], "references": [], "acknowledged": [],
           "kernels": [kernel(["nodes", i], "model-" + n["id"]) for i, n in enumerate(nodes) if n["type"] == "agent"]}
preview = store.preview_legacy_upgrade(resource["id"], expected_edit_token=resource["edit_token"], choices=request)
saved = store.apply_legacy_upgrade(resource["id"], expected_edit_token=resource["edit_token"],
        expected_projection_digest=preview["projection_digest"], choices=request)
doc = saved["document"]
for n in doc["nodes"]:
    cfg = n["config"]
    out = {k: cfg[k] for k in ("execution",) if k in cfg}
    if "kernel" in cfg: out["kernel.prompt"] = cfg["kernel"]["prompt"]; out["kernel.profile.model"] = cfg["kernel"]["profile"]["model"]
    print(n["id"], n["type"], json.dumps(out, sort_keys=True))
print("edges:", [(e["source_node_id"], e["source_port_id"], e["target_node_id"]) for e in doc["edges"]])
print("schema_version:", doc["schema_version"], "kind:", doc["kind"])
