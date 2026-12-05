# Recipe and Builder definitions on Goose: inventory, mapping and compatibility

Tracked by [haoxiang-xu/PuPu#550](https://github.com/haoxiang-xu/PuPu/issues/550). Decision:
[ADR-0007](decisions/0007-recipe-execution-on-goose.md). Architecture: [goose-architecture.md](goose-architecture.md).
Status: **design for review; no workflow, model or program was run on Goose.** Evidence labels
(**SRC**, **UPS**, **OURS**, **NOT_RUN**) are defined in goose-architecture.md §0. Pins are the same:
Goose `66a0e6c` (v1.61.1), PuPu v0.2.0 `d100f00`, Unchain `4276d71`.

**Scope (owner direction, 2026-12-04; [#555](https://github.com/haoxiang-xu/PuPu/issues/555#issuecomment-7420169832)).**
Goose runs only in PuPu **dev mode**, behind an explicit switch, with its own dev profile and binding.
Every Builder definition, Recipe, Workflow, Explore, Default, hooks pool and chat feature keeps its
current route for normal use and is not reduced. "Refused" below always means refused **for the dev
Goose experiment**; the same definition still runs normally on its current route. "Supported on
Goose" describes the dev experiment, not a production switch (#553).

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

Each example carries a label: **producer output** (written by real PuPu/Unchain code, with the build
named), **test assertion** (asserted by a real-store test in PuPu `d100f00`), or **hypothetical**
(a design consequence not exercised). E1, E2 and E4 were read from a local Skeleton store
(`pupu.skeleton_resource_store.v4`) written by a **development build on 2026-11-14 and 2026-11-21**,
not by the pinned v0.2.0 release; the built-in seeds they came from are the v0.2.0 source linked in
each example. Digests below are the store's `draft_digest` / `definition_digest`.

### E1. Explore (built-in, simple Agent)

Source: the built-in seed [`EXPLORE_RECIPE`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe_seeds.py#L40-L136)
and the Skeleton document that PuPu's legacy migration wrote for it (`legacy-7d46412105f1c86495860808`,
read from a local store; prompt shortened here). **Label: producer output (dev build, 2026-11-14),
draft digest `443532fcc1e249fde06b6ba18ab060fcc1a39d7ffa364f2aac7f2c9e01a9e449`.** Relevant nodes:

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
# plus, outside the recipe: config extensions.developer.enabled: false (§6.4 of the architecture)
```

The gateway serves exactly the seven enabled tools. In the v0.2.1 dev experiment the first slice serves `read`/`write`
and later `grep`/`glob`; `shell` needs the process service and `lsp` language-server processes, so a
v0.2.1 dev run of Explore on Goose is **refused with `tool_unavailable: shell, lsp`** until those land, or
runs with the reduced set if the user edits the pool. "Treat shell as read-only" is prompt text; the
gateway still applies `shell`'s approval policy. `images`/`files` inputs map to Goose message content
only if the provider supports them (#538); otherwise refused when non-empty.

**Not runnable on Goose as stored.** The stored Explore and Default documents carry a `kernel_draft`
(model `null`) and have not been through PuPu's legacy upgrade, while the projection reads an upgraded
v1 `kernel` (profile, credential, prompt). Built-ins must first go through the legacy upgrade, which
asks the user for a kernel choice per Agent node; until then preflight refuses with
`kernel_not_upgraded`. The projection below shows the result after that upgrade.

Lost or changed: per-tool history optimizers (Goose compacts), `max_iterations` vs Goose `max_turns`
(turn counting differs), the `context` output (no Goose equivalent: `null` is supplied where a binding
says `missing: "null"`, otherwise refused; see E3). The projection is only half of the gateway-only
guarantee: the generated Goose config must also disable the default `developer` builtin, because on
the ACP path a recipe's extensions are added to it (goose-architecture.md §6.4).

### E2. Default (built-in, Agent with a subagent reference)

Source: [`DEFAULT_RECIPE`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe_seeds.py#L138-L243)
and its migrated document `legacy-aa91b9383ac6c245d330799c` (**label: producer output, dev build,
2026-11-14, draft digest `778af6b3cb2ce0e0c360c146aed83b95816f1e4a57ab05f0d52b10265be452e0`**): prompt sentinel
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
Goose mode and run outside the gateway (goose-architecture.md §9). **Dev experiment: refused on Goose
(`subagent_pool_unsupported`)**; Default keeps its current route for everyone.
`worker` mode (`spawn_worker_batch`) is parallel delegation; it comes after single delegation.

### E3. Legacy a1→a2 exact-output chain

**Label: producer output, run by us.** Source chain: the legacy recipe used by PuPu's
[test_unchain_adapter_recipe_graph_runtime.py#L20-L38](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/tests/test_unchain_adapter_recipe_graph_runtime.py#L20-L38)
(`a1` prompt `"first {{#start.text#}}"`, `a2` prompt `"{{#a1.output#}} second"`). The same chain was
run through both real producers on 2026-12-03, Python 3.11.7, macOS, no model, store, app or network:

1. Unchain's converter `convert_legacy_definition` at `4276d71`
   ([script](evidence/goose-550/convert_legacy_chain.py), [output](evidence/goose-550/convert_legacy_chain.out.txt)):
   keeps the prompt text and the legacy fields; `diagnose_skeleton_draft` reports no diagnostics.
2. PuPu v0.2.0's real `SkeletonResourceStore.migrate_legacy` → `preview_legacy_upgrade` →
   `apply_legacy_upgrade` on a temporary store, with source trees from `git archive` of PuPu `d100f00`
   and Unchain `4276d71`, and kernel choices we supplied as inputs (copied from PuPu's own upgrade test;
   the upgrade requires the user to pick a kernel per Agent node)
   ([script](evidence/goose-550/upgrade_legacy_chain.py), [output](evidence/goose-550/upgrade_legacy_chain.out.txt)).
   The saved `schema_version: 1` document has, for `a2`:

```json
{"kernel.prompt": "{{#input.__legacy_prompt_0#}} second", "kernel.profile.model": "model-a2",
 "execution": {"inputs": [
   {"name": "message",           "missing": "error", "value": {"kind": "ref", "node_id": "a1", "path": ["message"]}},
   {"name": "context",           "missing": "null",  "value": {"kind": "ref", "node_id": "a1", "path": ["context"]}},
   {"name": "__legacy_prompt_0", "missing": "error", "value": {"kind": "ref", "node_id": "a1", "path": ["message"]}}],
  "outputs": [{"name": "message", "source": {"kind": "result", "path": ["message"]}},
              {"name": "context", "source": {"kind": "result", "path": ["context"]}}]}}
```

Two facts the mapping must respect: the legacy `output` becomes `message`, and the upgrade adds a
`context` hand-off from `a1` to `a2` (and to `end`) with `missing: "null"`. PuPu's upgrade test
[`test_each_legacy_node_uses_its_own_model_and_prompt_binding`](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/tests/test_skeleton_legacy_upgrade_save.py#L420-L438)
asserts the same binding on a different two-node chain.

Mapping (target design, Flow executor; in 0.2.x only in the dev experiment, while the chain keeps running normally on its current route): run `a1` as Goose session 1; its `message` is the exact text of Goose's
final assistant message for that turn (with a response schema, the validated JSON instead; the exact
boundary is an open item, §6). The executor substitutes it into `a2`'s instructions and starts Goose
session 2 with `a2`'s own model. No model decides order or value. `context` has no Goose equivalent:
the executor supplies `null`, which the `missing: "null"` binding admits; this is a behavior change
(the next Agent no longer receives the previous Agent's Unchain context) that the run preflight must
show and the user must acknowledge (§5). A binding of `context` with `missing: "error"` is refused.
**Dev experiment (v0.2.1): refused on Goose (`multiple_agent_nodes`); the chain keeps running on its current route.** Goose sub-recipes cannot replace this: separate sessions
picked by the parent model, so neither order nor exact hand-off is guaranteed.

### E4. Provider-free Workflow with typed parameters, If/Switch, Code, Tool Call, Skill Read, nested call

**Label: producer output (Builder in a dev build, last saved 2026-11-21), draft digest
`04871747331e04d26e17d580032a8ce8613845724c0acd7c7a37e18b20b14ea4`.** A Workflow (`kind: workflow`,
id `life`). Each Code node's source is referenced by a content-addressed path
`__pupu_code__/sha256/<digest>` and the bytes live in the store's code-source blobs; the Skill path is
redacted. Structure:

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

**Label: the pin is producer output; "after B is published" is hypothetical.** The `workflow_call`
above names `rev-1-03eee1ceaeb99ad6` of `test-workflow-2` (published revision, ordinal 1, definition
digest `03eee1ceaeb99ad6659b80ef5a8feb3988fdb234aae3b2f594b42b95ee414eca`, a Start→Code→End
Workflow). The store holds only that one revision; a second publish was not performed. By source,
publishing a new revision of `test-workflow-2` creates a new
`revision_id` and digest; the caller still names rev-1. At admission PuPu freezes the full transitive
closure and checks every digest ([skeleton_workflow_snapshot.py#L142-L231](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_workflow_snapshot.py#L142-L231));
the Flow executor resolves only from that frozen snapshot, never from the live store. The Goose
recipe `version` field is a file-format semver and plays no part in pinning.

### E6. A Goose recipe offered for import

**Label: hypothetical** (Goose import is not a PuPu feature today). A Goose recipe file with `retry`, `sub_recipes`, non-gateway `extensions`, or `parameters` of type
`file` is refused at import: `retry` runs `sh -c` outside the gateway
([retry.rs#L42-L104](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L42-L104)),
sub-recipes are model-directed, extensions bypass the gateway, and `file` parameters read host files.
A recipe with only `title/description/instructions/prompt/settings/response` imports as a new
single-Agent draft (§4), so it then follows the normal Builder path.

## 3. Compatibility matrix

Legend: **G1** = runs in the dev Goose experiment in v0.2.1 (#522); **G2** = Flow executor target design (#535; dev experiment only in 0.2.x); **G3** =
v0.2.3 (#533 delegation); **L** = not in the dev experiment; every case keeps its current route for normal use regardless of this column; **—** =
not an existing capability. "Cutover (#553)" says whether the case blocks the v0.2.4 production
cutover until resolved; a blocker can only be cleared by delivery or an explicit owner decision.

| Case | Legacy `.recipe` | Skeleton Agent | Skeleton Workflow | Goose stage | Cutover (#553) | Notes / lost fields |
| --- | --- | --- | --- | --- | --- | --- |
| Simple Agent (one node, toolkit pool) | yes | yes | n/a | **G1** if the gateway serves every enabled tool | — | `context` output → `null`; history optimizers dropped; `max_iterations`→`max_turns` |
| Explore as a root Agent | yes | yes | n/a | G1 after `shell`/`lsp` are served | blocker until served | E1 |
| Default (Explore in subagent pool) | yes | yes | n/a | **L** in v0.2.1, G3 | **blocker** until #533 | E2; #553 |
| a1→a2 exact output | yes (textual `{{#a1.output#}}`) | yes (explicit binding, `output`→`message`, `context` hand-off) | n/a | G2 | blocker until #535 | E3 |
| Kernel profile and auth (`kernel_profile_auth_v1`: `profile.provider/protocol/endpoint/model/credential_ref`, `context_window`, `output_limit`) | model string only | yes (after legacy upgrade; `kernel_draft` refused) | n/a | G1 for `openai`/`anthropic` with API key (credential path: #523) | blocker for profiles whose provider is not allowlisted | `credential_ref` → OpenBox provider-credential path → Goose process env (architecture §6.2; owned by #523 (v0.2.1); needed for any real Goose run, not for the offline steps); `protocol`/`endpoint` → Goose provider config; `output_tokens` → `GOOSE_MAX_TOKENS`, `context_window` → `GOOSE_CONTEXT_LIMIT`, `output_limit` checked against the model; effective values verified by wire capture or the run is refused (§4), never dropped; CLI/ACP-backed providers refused |
| Structured output (`kernel.json_schema`, `structured_output_v1`) | no | yes | n/a | G1 | — | → Goose recipe `response.json_schema` (final-output tool); providers without support refused (Goose's own unsupported-message path) |
| Typed required/default params | Start outputs only (`text/images/files`) | Start outputs | closed `input_schema` | G2 | blocker until #535 | Goose params are strings; not used |
| Provider-free Start→End | no (needs ≥1 Agent) | no (needs Agent) | yes | G2, zero model requests | blocker until #535 | E4 |
| If/Switch, selected branch only | no | yes | yes | G2 | blocker until #535 | E4 |
| Concurrency | single chain, sequential | exclusive DAG: one outlet taken per branch, no parallel branches | same | G2 sequential | — | No parallel node execution exists today, none is added |
| Subagent pool / delegation (`parallel_safe`, `allowed_modes` delegate/handoff/worker, `spawn_worker_batch`) | yes | yes | forbidden | G3 | **blocker** until #533 | Worker batches are the only parallelism today; they arrive after single delegation, and `parallel_safe: false` children are never run in parallel |
| Memory and context (Memory V2, subagent `memory_policy` ephemeral/scoped_persistent, `history: root`, `overflow`) | via chat Context V2 | yes | n/a | not on the Goose route in v0.2.1; #531 (v0.2.2) | **blocker** until #531 | Goose owns its context and compaction; `history`/`overflow` dropped with acknowledgement; memory reaches Goose only through OpenBox memory tools (#531) |
| Code node / Python environment | no | yes | yes | G2 | blocker until #535 | Python environment revision replaces `environment_profile_id` lookup |
| Tool Call node | no | yes | yes | G2 | blocker until #535 | Same invocation core as Goose tool calls |
| Skill Read | no | yes | yes | G2 with #536 | blocker until #536 | — |
| Nested Workflow call, pinned revision | no | yes | yes | G2 | blocker until #535 | E5 |
| Hooks pool | no | yes | forbidden | refused until #535 designs it | **blocker** until a design or an explicit owner decision recorded on #553 | Phase hooks have no Goose equivalent we can govern; Goose plugin hooks are disabled |
| Tool approval and deny | yes (kernel confirm) | yes (+ `approval_timeout_ms`) | yes | G1 for Agent tool calls, G2 for Tool Call nodes | — | Approval in OpenBox core; expires; never inherited |
| Stop | yes | yes | yes | G1 | — | Stop admission → `session/cancel` → cancel invocations → record outcomes |
| Checkpoint / recovery | Context V2 graph checkpoints | durable exclusive DAG v2, recovery envelopes ([recovery.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/recovery.py)) | same | First #522 checkpoint: restart leaves open calls `unknown`, no replay. v0.2.1 release outcome (#527): Goose session restore plus invocation reconciliation. G2: per-node journal | blocker until #527/#535 | An Agent node in flight at crash becomes `outcome_unknown`; Goose `session/load` restores the conversation, not the effect |
| FYI/BTW/queue during a run | chat only ([interject_router.py](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/interject_router.py)); recipe runs: — (#214) | — | — | G1 chat: **queue only**; btw/fyi refused with a reason | blocker for chat btw/fyi (D4) | Goose steer is `_goose/unstable/session/steer`; not used in the first path |
| Unknown outcome | `outcome_unknown` | `outcome_unknown` | same | G1 | — | Never retried, never re-run on Unchain |
| Arbitrary cycles | rejected | rejected | rejected | — | — | Not a requirement |


## 4. v0.2.1 dev-mode Builder path (#522)

Everything in this section happens only with the dev switch on and a dev profile; with it off the
Builder behaves exactly as today.

No schema change in v0.2.1. PuPu's store validates documents with `unchain.skeleton`
([skeleton_resource_store.py#L18-L30](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/skeleton_resource_store.py#L18-L30)),
so a new schema version would need a validator owner outside Unchain first. v0.2.1 therefore keeps
`schema_version: 1` documents unchanged and records the engine choice next to them. Validation in
v0.2.1 still goes through `unchain.skeleton` inside PuPu's store; that is an allowed transitional
dependency until #551, and it validates the definition only, it does not execute it.

1. **Create** (dev mode): Builder "New Agent" creates an ordinary v1 Agent draft (Start→Agent→End + toolkit pool,
   Agent node with its v1 `kernel`). Choosing "Goose" writes an **engine binding record** in the PuPu
   store, keyed by resource ID and draft digest: `{engine: "goose", goose_artifact, provider allowlist
   entry}`. The document itself is untouched. Owner: #522 (PuPu store change plus the OpenBox
   preflight that reads it).
2. **Save / reopen**: unchanged store, edit tokens and digests. A draft edit that changes the digest
   keeps the binding only if the user saves with Goose still selected; a stale binding is refused at
   run time (`engine_binding_stale`).
3. **Run preflight** (before any dispatch), refusing with a typed reason:
   `unsupported_node:<type>`, `multiple_agent_nodes`, `subagent_pool_unsupported`,
   `hooks_pool_unsupported`, `tool_unavailable:<names>`, `context_required` (a `context` binding with
   `missing: "error"`), `attachments_unsupported`, `provider_not_allowlisted`, `engine_binding_missing`,
   `engine_binding_stale`, `budget_unverifiable`, `budget_not_preservable`, `kernel_not_upgraded` (the Agent node still has a `kernel_draft` instead of an
   upgraded `kernel`), `goose_command_prefix`, and every goose-architecture.md §6.5 check (including
   `developer_absent`, `provider_allowlisted`, `no_custom_providers`, `no_skills`, `no_slash_commands`).
4. **Run**: v1 `kernel` → projection (E1 shape; `kernel.profile` → provider/model, `credential_ref` →
   credential path, `prompt` → instructions with bindings substituted, `max_iterations` →
   `max_turns` (a turn limit, not a token limit), `json_schema` → `response.json_schema`, and the
   token budgets below) → `goose acp` session → gateway → invocation core → Python/Rust workers →
   results to Goose → final message → End output `message`.

   **Token budgets are preserved or the run is refused.** Unchain validates `output_tokens ≤
   output_limit` and `output_tokens < context_window`
   ([kernel_config.py#L59-L69](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/kernel_config.py#L59-L69)) and sends
   `output_tokens` as the provider's output cap; E3's input has `context_window: 8192`,
   `output_limit: 2048`, `output_tokens: 512`. On Goose:
   - `output_tokens` → `GOOSE_MAX_TOKENS` (read by Goose's model config,
     [model_config.rs#L108](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/model_config.rs#L108); [config/base.rs#L1388-L1397](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L1388-L1397));
   - `context_window` → `GOOSE_CONTEXT_LIMIT` ([config/base.rs#L1377-L1386](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L1377-L1386));
   - `output_limit` is the profile's ceiling; it is checked against the provider's model, not sent.
   Precedence, read from source (**SRC**): `GOOSE_MAX_TOKENS` fills `max_tokens` first
   ([model_config.rs#L108](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/model_config.rs#L108), [oi-kit model.rs#L225-L229](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-provider-types/src/model.rs#L225-L229)),
   and the canonical per-model limits applied afterwards only fill a value that is still empty
   ([model_config.rs#L83-L91](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/model_config.rs#L83-L91), [oi-kit model.rs#L174-L183](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-provider-types/src/model.rs#L174-L183)),
   so the configured output cap wins. `GOOSE_CONTEXT_LIMIT` is passed as the override to the
   provider's context-limit resolver ([context_limit.rs#L7-L10](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/context_limit.rs#L7-L10);
   field [oi-kit model.rs#L44-L45](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-provider-types/src/model.rs#L44-L45)). The generated
   config sets no per-model `max_tokens` that could fill the value earlier. **Runtime confirmation**
   (AC-070): offline step A captures the actual request against a loopback fixture provider, and its
   `max_tokens`/`max_output_tokens` field must equal `output_tokens`; until a binary has passed that
   capture, preflight refuses with `budget_unverifiable`. `budget_not_preservable` means a saved value
   above what the selected model allows (its canonical output or context limit). The keys
   are process-wide, so one Goose process serves only bindings with the same budgets (in v0.2.2 the
   Flow executor starts one Goose process per distinct Agent-node budget).
5. **Approve / deny**: in the existing approval UI, backed by the OpenBox core.
6. **Complete**: End output recorded; run summary links the invocation receipts and the Goose session.
7. **Current route stays the default**: a document without a Goose binding, or one refused by the
   dev preflight, runs on its current route as it does today; a Goose failure never silently re-runs
   it there, the user starts that run.

## 5. Migration and version policy

- Original `.recipe` files, migrated v1 documents and all published revisions are kept. Nothing is
  rewritten in place; conversions create a new draft and publishing creates a new revision.
- v0.2.1: v1 documents plus a PuPu-side engine binding (§4). Dropped Unchain-only kernel fields
  (`history`, `overflow`, per-tool optimizers, `context` hand-off) are listed in the run preflight
  result of the dev experiment and need the user's acknowledgement there, once per draft digest; normal
  runs on the current route are unaffected.
- v0.2.2 (#535, target design; in 0.2.x dev experiment only, normal documents are not converted
  before #553): `schema_version: 2` replaces the Agent node's Unchain `kernel` block with an
  engine-neutral `goose` block and makes the engine choice part of the document. This is a **scoped
  redesign** of the Agent node only; the graph, bindings, branches, Code, Tool Call and Workflow
  Call semantics stay those of v1. #535 must name the v2 validator's owner outside Unchain (proposed:
  an OpenBox validator crate used by both the Flow executor and PuPu's store via the Host) before v2
  documents can be saved.
- A Workflow's format does not change; only its executor would (G2), and in 0.2.x only in the dev
  experiment; normal Workflow execution stays on its current route until #553.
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
| v2 validator owner outside Unchain | #535 | Required before any v2 save |
| Unchain `context` hand-off between Agents | #535 / #531 | Today supplied as `null` with acknowledgement; a governed equivalent may come from memory (#531) |
| Skills service for `skill_read` and skill scripts | #536 | Service not defined yet |
