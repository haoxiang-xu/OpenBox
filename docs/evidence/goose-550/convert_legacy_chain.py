"""Run Unchain 4276d71a convert_legacy_definition on a legacy a1->a2 recipe chain.

Usage: git -C <unchain checkout> archive 4276d71a811c1229915843bed60c5b3273dd74a4 src/unchain | tar -x -C <dir>
       python3 -I convert_legacy_chain.py <dir>/src
Pure conversion and draft diagnostics only: no model, no store, no network.
"""
import json, sys
sys.path.insert(0, sys.argv[1])
from unchain.skeleton.legacy import convert_legacy_definition
from unchain.skeleton.validation import diagnose_skeleton_draft
recipe = {
  "name": "Graph", "description": "", "model": "ollama:test", "max_iterations": None,
  "agent": {"prompt_format": "soul", "prompt": ""}, "toolkits": [], "subagent_pool": [],
  "nodes": [
    {"id": "start", "type": "start", "outputs": [{"name": "text", "type": "string"}]},
    {"id": "a1", "type": "agent", "override": {"prompt": "first {{#start.text#}}"}, "outputs": [{"name": "output", "type": "string"}]},
    {"id": "a2", "type": "agent", "override": {"prompt": "{{#a1.output#}} second"}, "outputs": [{"name": "output", "type": "string"}]},
    {"id": "end", "type": "end"}],
  "edges": [
    {"id": "e1", "kind": "flow", "source_node_id": "start", "source_port_id": "out", "target_node_id": "a1", "target_port_id": "in"},
    {"id": "e2", "kind": "flow", "source_node_id": "a1", "source_port_id": "out", "target_node_id": "a2", "target_port_id": "in"},
    {"id": "e3", "kind": "flow", "source_node_id": "a2", "source_port_id": "out", "target_node_id": "end", "target_port_id": "in"}]}
doc = convert_legacy_definition("recipe", recipe, resource_id="legacy-example")
for n in doc["nodes"]:
    c = dict(n["config"]); c.pop("legacy_recipe", None); c.pop("legacy_source", None)
    print(n["id"], n["type"], json.dumps(c, sort_keys=True))
print("diagnostics:", [(d.code, d.path) for d in diagnose_skeleton_draft(doc)])
