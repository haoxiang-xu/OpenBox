# Recipe and Builder definitions on Goose: inventory, mapping and compatibility

Tracked by [haoxiang-xu/PuPu#550](https://github.com/haoxiang-xu/PuPu/issues/550). Decision:
[ADR-0007](decisions/0007-recipe-execution-on-goose.md). Architecture: [goose-architecture.md](goose-architecture.md).
Status: **design for review; no workflow, model or program was run on Goose.** Evidence labels
(**SRC**, **UPS**, **OURS**, **NOT_RUN**) are defined in goose-architecture.md §0. Pins are the same:
Goose `66a0e6c` (v1.61.1), PuPu v0.2.0 `d100f00`, Unchain `4276d71`.

## 1. Inventory: two families, kept apart

| Family | Where it lives | What it can express (**SRC**) | Status at v0.2.0 |
| --- | --- | --- | --- |
| Legacy `.recipe` | `~/.pupu/agent_recipes/<Name>.recipe`, parsed by [recipe.py](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py) | One Start, one End, one or more Agents in a **single chain**; each node at most one flow in and out ([#L269](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py#L269)); cycles rejected ([#L299](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py#L299)); toolkit and subagent pools attached; prompt variables `{{#node.field#}}` that must refer upstream ([#L18](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py#L18), [#L231-L242](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py#L226-L242)) | Shipped. Executed by Unchain Agents per node ([unchain_adapter.py `_stream_recipe_graph_events`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/unchain_adapter.py#L9337)). Migrated into the Skeleton store by `migrate_legacy` / `apply_legacy_upgrade` ([skeleton_resource_store.py#L1509](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_resource_store.py#L1509), [#L278](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_resource_store.py#L278)) |
| Skeleton Agent (`kind: agent`) | `~/.pupu/skeletons/resources.sqlite3` | Node types `start, end, agent, toolkit_pool, subagent_pool, hooks_pool, if_else, switch_case, tool_call, skill_read, code, workflow_call` ([schema.py#L10-L14](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/schema.py#L10-L14)); exclusive DAG, cycles diagnosed ([validation.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/validation.py)); explicit input/output bindings; per-Agent `kernel` (profile, prompt, max_iterations, history, overflow, json_schema) | Shipped; runtime protocol `skeleton_execution` ≥ 1.7 with features such as `durable_exclusive_dag_v2`, `explicit_bindings_v1`, `pinned_workflow_calls_v1` ([skeleton_runtime_capability.py](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_runtime_capability.py)) |
| Skeleton Workflow (`kind: workflow`) | same store; published revisions in `workflow_versions` | Same graph minus `agent`, pools and hooks ([schema.py#L14](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/schema.py#L14)), so provider-free; closed `input_schema` with required parameters or explicit defaults ([workflow_inputs.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/workflow_inputs.py)); published `(workflow_id, revision_id, ordinal, definition_digest)` and frozen dependency closure ([skeleton_workflow_snapshot.py#L142](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_workflow_snapshot.py#L142)) | Shipped |
| Goose recipe | not a PuPu family | instructions/prompt, string-valued parameters, extensions, settings, response schema, sub-recipes, retry ([recipe/mod.rs#L44-L134](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/recipe/mod.rs#L44-L134)) | Used only as the per-run projection of one Agent node (ADR-0007) |

Not in scope as an existing requirement: arbitrary graph cycles (both families reject them),
FYI/BTW/steer during recipe runs (open as [#214](https://github.com/haoxiang-xu/PuPu/issues/214)), and
public sharing/export of definitions (#540/#541).

Uncommitted or future work, kept separate: the OpenBox tool bridge in PuPu (`route_openbox_tools.py`,
`electron/main/services/openbox/tools.js`) exists only in an unpublished local snapshot, and Goose
execution of any definition is NOT_RUN.

## 2. Real mapping examples

All examples are producer output or producer-asserted output, not hand-made fixtures.

### E1. Explore (built-in, simple Agent)

Source: the built-in seed [`EXPLORE_RECIPE`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe_seeds.py#L40-L136)
and the Skeleton document that PuPu's legacy migration wrote for it (`legacy-7d46412105f1c86495860808`,
read from a real local store; prompt shortened here). Relevant nodes:

```json
{"id": "agent_main", "type": "agent", "config": {
   "execution": {"inputs": [
      {"name": "text",   "missing": "error", "value": {"kind": "ref", "node_id": "start", "path": ["text"]}},
      {"name": "images", "missing": "null",  "value": {"kind": "ref", "node_id": "start", "path": ["images"]}},
      {"name": "files",  "missing": "null",  "value": {"kind": "ref", "node_id": "start", "path": ["files"]}}],
    "outputs": [{"name": "message", "source": {"kind": "result", "path": ["message"]}},
                {"name": "context", "source": {"kind": "result", "path": ["context"]}}]},
   "kernel_draft": {"model": null, "max_iterations": null, "prompt": "## Identity\nYou are Explore — a read-only …"}}}
{"id": "tp_1", "type": "toolkit_pool", "config": {"merge_with_user_selected": false,
   "toolkits": [{"id": "core", "enabled_tools": ["read","grep","glob","lsp","web_fetch","shell","ask_user_question"]}]}}
```

Projection on Goose (NOT_RUN; what OpenBox would pass in `_meta.recipeDeeplink`):

```yaml
version: "1.0.0"                 # Goose recipe FORMAT version, not a PuPu revision
title: Explore
instructions: "<kernel prompt with {{#start.text#}} etc. already substituted by OpenBox>"
settings: { goose_provider: <binding>, goose_model: <user's selected model; source model is null>, max_turns: <unset> }
extensions:
  - { type: streamable_http, name: openbox, uri: "http://127.0.0.1:<port>/mcp/<binding>", timeout: <> approval expiry }
# no parameters, no sub_recipes, no retry, no response (no json_schema in source)
```

The gateway serves exactly the seven enabled tools. In v0.2.1 the first slice serves `read`/`write`
and later `grep`/`glob`; `shell` needs the process service and `lsp` language-server processes, so a
v0.2.1 run of Explore on Goose is **refused with `tool_unavailable: shell, lsp`** until those land, or
runs with the reduced set if the user edits the pool. "Treat shell as read-only" is prompt text; the
gateway still applies `shell`'s approval policy. `images`/`files` inputs map to Goose message content
only if the provider supports them (#538); otherwise refused when non-empty.

Lost or changed: per-tool history optimizers (Goose compacts), `max_iterations` vs Goose `max_turns`
(turn counting differs), the `context` output (no Goose equivalent; the node exposes `message` only
and a definition that binds `context` downstream is refused).

### E2. Default (built-in, Agent with a subagent reference)

Source: [`DEFAULT_RECIPE`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe_seeds.py#L138-L243)
and its migrated document `legacy-aa91b9383ac6c245d330799c`: prompt sentinel
`{{USE_BUILTIN_DEVELOPER_PROMPT}}`, `core` with all tools, `merge_with_user_selected: true`, and

```json
{"id": "sp_1", "type": "subagent_pool", "config": {"subagents": [{"name": "Explore",
  "source": {"kind": "agent_ref", "agent_id": "legacy-7d46412105f1c86495860808"},
  "allowed_modes": ["delegate", "worker"], "output_mode": "summary",
  "memory_policy": "ephemeral", "parallel_safe": true, "allowed_tools": null, "disabled_tools": []}]}}
```

Mapping: the Agent part projects like E1 (the sentinel resolves to PuPu's built-in developer prompt
before projection; user-selected toolkits are merged at admission and frozen into the binding). The
subagent pool needs delegation with parent identity, budget and cancellation: OpenBox gateway tool
`delegate` that starts a child Goose binding projected from the referenced Explore revision (#533,
v0.2.3). Goose's `summon`/sub-recipes are not used: they are model-directed, inherit the parent's
Goose mode and run outside the gateway (goose-architecture.md §9). **v0.2.1: refused on Goose
(`subagent_pool_unsupported`)**; Default keeps its current route unless HAOXIANG decides otherwise (D1).
`worker` mode (`spawn_worker_batch`) is parallel delegation; it comes after single delegation.

### E3. Legacy a1→a2 exact-output chain

Source: a legacy chain where `a2`'s prompt is `"{{#a1.output#}} second"` (as in
[test_unchain_adapter_recipe_graph_runtime.py#L20-L38](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/tests/test_unchain_adapter_recipe_graph_runtime.py#L20-L38)).

Producer output, step 1: running Unchain's real converter `convert_legacy_definition` at `4276d71` on
that chain (pure function, no model; [script](evidence/goose-550/convert_legacy_chain.py) and
[output](evidence/goose-550/convert_legacy_chain.out.txt), run 2026-12-03 with Python 3 on macOS) keeps the text and the
legacy fields, and passes `diagnose_skeleton_draft` with no diagnostics:

```text
a1 agent {"prompt": {"kind": "text", "text": "first {{#start.text#}}"}, "legacy_fields": {...}}
a2 agent {"prompt": {"kind": "text", "text": "{{#a1.output#}} second"}, "legacy_fields": {...}}
```

Step 2: PuPu's legacy upgrade turns the textual reference into an explicit binding and **renames the
legacy `output` to `message`**. Asserted by the real-store test
[`test_each_legacy_node_uses_its_own_model_and_prompt_binding`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/tests/test_skeleton_legacy_upgrade_save.py#L420-L438):

```json
{"kernel": {"prompt": "Beta {{#input.__legacy_prompt_0#}}", "profile": {"model": "model-b", "…": "…"}},
 "execution": {"inputs": [{"name": "__legacy_prompt_0", "value": {"kind": "ref", "node_id": "agent_main", "path": ["message"]}}]}}
```

Mapping (v0.2.2, Flow executor): run `agent_main` as Goose session 1; its `message` output is the exact
text of Goose's final assistant message for that turn (ACP final message chunks concatenated; with a
response schema, the validated JSON instead). The executor substitutes that string into the second
node's instructions and starts Goose session 2 with model `model-b`. No model decides the order or
the value. Each node keeps its own model and prompt. **v0.2.1: refused (`multiple_agent_nodes`).**
Not achievable with Goose sub-recipes: they are separate sessions picked by the parent model, so
neither order nor exact hand-off is guaranteed.

### E4. Provider-free Workflow with typed parameters, If/Switch, Code, Tool Call, Skill Read, nested call

Source: a Workflow saved by the actual Builder in a local store (`kind: workflow`, id `life`; code
bodies are stored by digest, a Skill path is redacted). Structure:

```text
input_schema: {type: object, required: [text, mode], additionalProperties: false,
               properties: {text: {type: boolean}, mode: {type: string}}}
start ──► if  [all: start.text is_not_null, start.text eq true]
           ├─ true ─► switch on start.mode  cases "1","2","3", default
           │           ├─ default ─► end
           │           ├─ case-1  ─► end
           │           ├─ case-2  ─► code   (env profile "builtin", result_schema {message, mode}, 30 s) ─► end
           │           └─ case-3  ─► code-2 (same shape) ─► end
           └─ false ─► skill_read "workflow-test-notes"
                       ─► tool_call glob(pattern="*.md"), on_error: continue, approval_timeout_ms: 300000
                       ─► workflow_call {workflow_id: test-workflow-2, revision_id: rev-1-03eee1ceaeb99ad6}
                       ─► end
end.outputs: out := start.text   (binding renamed via end input "renamed")
```

Mapping (v0.2.2, Flow executor, no Goose, zero model requests):

| Node | Executes in | Preserved | Refusal condition |
| --- | --- | --- | --- |
| `start` / `input_schema` | Flow executor | Closed JSON Schema, required/default, typed booleans | Missing required, wrong type, extra property |
| `if_else`, `switch_case` | Flow executor; port of [conditions.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/conditions.py) semantics (strict equality without bool/int mixing, `default` reserved) | Only the selected outlet's nodes run; unselected nodes record no effect | Unavailable input; operand type mismatch |
| `code` | OpenBox Python environment resolved from `environment_profile_id`, source by content digest, result validated against `result_schema`, log/result byte caps, timeout | Same contract as [code_runtime.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/code_runtime.py) | Profile has no pinned environment revision; source digest mismatch |
| `tool_call` | Invocation core (same policy, approval, receipt as Goose calls) | `on_error: continue` returns the typed error as data; `approval_timeout_ms` becomes the approval expiry | Tool not served by any admitted environment |
| `skill_read` | Skills service (#536) | name/content outputs | Skill source not admitted |
| `workflow_call` | Flow executor, child frame | Resolved only from the admitted frozen snapshot; depth ≤ 32; ancestor recursion refused | Revision or digest not in the snapshot |
| `end` | Flow executor | Only End output completes the root (`end_only_root_completion_v1`) | — |

Goose recipe equivalent: none. Goose recipe parameters declare an input type but carry `default` and supplied values as strings
([recipe/mod.rs#L182-L212](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/recipe/mod.rs#L182-L212)),
there is no branch construct, and a Workflow has no Agent to run.

### E5. Pinned A stays A after B is published

The `workflow_call` above names `rev-1-03eee1ceaeb99ad6` of `test-workflow-2` (published revision,
ordinal 1, a Start→Code→End Workflow). Publishing a new revision of `test-workflow-2` creates a new
`revision_id` and digest; the caller still names rev-1. At admission PuPu freezes the full transitive
closure and checks every digest ([skeleton_workflow_snapshot.py#L142-L231](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_workflow_snapshot.py#L142-L231));
the Flow executor resolves only from that frozen snapshot, never from the live store. The Goose
recipe `version` field is a file-format semver and plays no part in pinning.

### E6. A Goose recipe offered for import

A Goose recipe file with `retry`, `sub_recipes`, non-gateway `extensions`, or `parameters` of type
`file` is refused at import: `retry` runs `sh -c` outside the gateway
([retry.rs#L42-L104](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L42-L104)),
sub-recipes are model-directed, extensions bypass the gateway, and `file` parameters read host files.
A recipe with only `title/description/instructions/prompt/settings/response` imports as a new
Skeleton v2 Agent draft (one Agent node), so it then follows the normal Builder path.

## 3. Compatibility matrix

Legend: **G1** = supported on Goose in v0.2.1 (#522); **G2** = v0.2.2 Flow executor (#535); **G3** =
v0.2.3 (#533 delegation); **L** = stays on the explicitly selected legacy route until then; **—** =
not an existing capability.

| Case | Legacy `.recipe` | Skeleton Agent | Skeleton Workflow | Goose stage | Notes / lost fields |
| --- | --- | --- | --- | --- | --- |
| Simple Agent (one node, toolkit pool) | yes | yes | n/a | **G1** if the gateway serves every enabled tool | `context` output, history optimizers dropped; `max_iterations`→`max_turns` |
| Explore as a root Agent | yes | yes | n/a | G1 after `shell`/`lsp` are served | E1 |
| Default (Explore in subagent pool) | yes | yes | n/a | **L** in v0.2.1, G3 | E2; decision D1 |
| a1→a2 exact output | yes (textual `{{#a1.output#}}`) | yes (explicit binding, `output`→`message`) | n/a | G2 | E3 |
| Typed required/default params | Start outputs only (`text/images/files`) | Start outputs | closed `input_schema` | G2 | Goose params are strings; not used |
| Provider-free Start→End | no (needs ≥1 Agent) | no (needs Agent) | yes | G2, zero model requests | E4 |
| If/Switch, selected branch only | no | yes | yes | G2 | E4 |
| Code node / Python environment | no | yes | yes | G2 | Python environment revision replaces `environment_profile_id` lookup |
| Tool Call node | no | yes | yes | G2 | Same invocation core as Goose tool calls |
| Skill Read | no | yes | yes | G2 with #536 | — |
| Nested Workflow call, pinned revision | no | yes | yes | G2 | E5 |
| Subagent pool / delegation / worker batch | yes | yes | forbidden | G3 | E2 |
| Hooks pool | no | yes | forbidden | refused until #535 designs it | Phase hooks have no Goose equivalent we can govern; plugin hooks are disabled (§9 of the architecture) |
| Tool approval and deny | yes (kernel confirm) | yes (+ `approval_timeout_ms`) | yes | G1 for Agent tool calls, G2 for Tool Call nodes | Approval in OpenBox core; expires; never inherited |
| Stop | yes | yes | yes | G1 | Stop admission → `session/cancel` → cancel invocations → record outcomes |
| Checkpoint / recovery | Context V2 graph checkpoints | durable exclusive DAG v2, recovery envelopes ([recovery.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/recovery.py)) | same | G1 only "restart shows Unknown, no replay"; G2 per-node journal | An Agent node in flight at crash becomes `outcome_unknown`; Goose `session/load` restores the conversation, not the effect (#527) |
| FYI/BTW/queue during a run | chat only ([interject_router.py](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/interject_router.py)); recipe runs: — (#214) | — | — | G1 chat: **queue only**; btw/fyi refused with a reason | Goose steer is `_goose/unstable/session/steer`; not used in the first path (decision D4) |
| Unknown outcome | `outcome_unknown` | `outcome_unknown` | same | G1 | Never retried, never re-run on Unchain |
| Arbitrary cycles | rejected | rejected | rejected | — | Not a requirement |

## 4. v0.2.1 basic Builder path (#522)

1. **Create**: Builder "New Agent" on the Goose engine creates a `schema_version: 2` draft with
   Start→Agent→End and a toolkit pool. The engine selector shows Goose and the legacy route; the choice
   is stored in the document, not inferred at run time.
2. **Save / reopen**: unchanged PuPu store, edit tokens and digests. v1 documents open as before.
3. **Run preflight** (before any dispatch), refusing with a typed reason:
   `unsupported_node:<type>`, `multiple_agent_nodes`, `subagent_pool_unsupported`,
   `hooks_pool_unsupported`, `tool_unavailable:<names>`, `context_output_bound`,
   `attachments_unsupported`, `engine_binding_missing`, and every goose-architecture.md §6.3 check.
4. **Run**: projection (E1 shape) → `goose acp` session → gateway → invocation core → Python/Rust
   workers → results to Goose → final message → End output `message`.
5. **Approve / deny**: in the existing approval UI, backed by the OpenBox core.
6. **Complete**: End output recorded; run summary links the invocation receipts and the Goose session.
7. **Legacy route stays usable**: an unsupported or v1 document can be run on the legacy route only by
   explicit user choice before admission; a Goose failure never triggers it.

## 5. Migration and version policy

- Original `.recipe` files, migrated v1 documents and all published revisions are kept. Nothing is
  rewritten in place; the Builder creates a new draft for each conversion and a new revision on publish.
- v1 → v2 conversion maps an Agent node's `kernel` to the `goose` block: `profile` →
  provider/model binding, `prompt` → instructions template, `max_iterations` → `max_turns` (flagged
  as changed meaning), `json_schema` → response schema. `history: root` and `overflow` have no Goose
  equivalent and are shown to the user as dropped; the conversion needs the user's acknowledgement,
  like today's legacy-upgrade choices.
- A Workflow's format does not change; only its executor does (G2).
- Old runs are never moved: an admitted legacy run finishes or stops on its own engine; history is
  read-only legacy data.
- Validation at load refuses unknown fields (closed objects), unknown schema versions and digest
  mismatches; a refused document stays editable.

## 6. Open items handed to implementation tickets

| Item | Owner ticket | Why it is open |
| --- | --- | --- |
| Exact "final message" boundary for an Agent node's `message` output on Goose (text vs structured response) | #522 / #535 | Must be observed on the packaged Goose ACP stream |
| Hooks pool semantics | #535 | No governed equivalent; needs a design or an owner decision to drop |
| `images`/`files` Start outputs to Goose content | #538 | Provider-dependent |
| Delegation and worker batches | #533 | Needs child bindings and budgets |
| Skills service for `skill_read` and skill scripts | #536 | Service not defined yet |
