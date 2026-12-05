# ADR-0007: Recipe and Builder execution on Goose

- Date: 2026-12-03 (America/Vancouver)
- Status: proposed for independent acceptance ([haoxiang-xu/PuPu#550](https://github.com/haoxiang-xu/PuPu/issues/550))
- Builds on: [ADR-0006](0006-goose-native-foundation.md), [goose-architecture.md](../goose-architecture.md)
- Evidence and real mappings: [recipe-compatibility.md](../recipe-compatibility.md)
- Joint #522 start gate: [goose-522-readiness.md](../goose-522-readiness.md)

**Scope (owner direction, 2026-12-04; [#555](https://github.com/haoxiang-xu/PuPu/issues/555#issuecomment-7420169832)).**
Goose runs only in PuPu **dev mode**, behind an explicit switch, with its own dev profile and binding.
Every Builder definition, Recipe, Workflow, Explore, Default, hooks pool and chat feature keeps its
current route for normal use and is not reduced. "Refused" below always means refused **for the dev
Goose experiment**; the same definition still runs normally on its current route. "Supported on
Goose" describes the dev experiment, not a production switch (#553).

## Context

PuPu has two definition families, not one: the legacy `.recipe` JSON (a single chain of Agents,
[recipe.py](https://github.com/haoxiang-xu/PuPu/blob/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb/unchain_runtime/server/recipe.py))
and the Skeleton document (`schema_version: 1`, `kind: agent | workflow`, an exclusive DAG with explicit
bindings, branches, Code, tool calls, Skills and pinned Workflow calls,
[Unchain schema.py](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/skeleton/schema.py#L10-L14)).
Legacy recipes are already migrated into the Skeleton store by PuPu's legacy upgrade. Goose's
recipe is a different thing that shares the word: instructions, prompt, typed-as-string parameters,
extensions, settings, a response schema, experimental sub-recipes and shell-command retry
([recipe/mod.rs#L44-L88](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/recipe/mod.rs#L44-L88)).
It has no graph, no typed ports, no deterministic branch and no revision pin.

## Decision

1. **PuPu's Skeleton document stays the source of truth** for every Builder definition. Legacy
   `.recipe` files are not executed on Goose directly; they go through PuPu's existing legacy upgrade
   into Skeleton first, and the original file is kept.
2. **Agent nodes run on Goose through a per-run projection.** OpenBox resolves the node's bindings,
   then builds an ephemeral Goose recipe (instructions, provider/model, `max_turns`, response schema,
   `extensions = [OpenBox gateway]`, no `parameters`, no `sub_recipes`, no `retry`) and passes it to
   `goose acp` at session creation. On the ACP path a recipe's extensions are **added to** Goose's
   default `developer` builtin, so the projection alone is not gateway-only: the Host's generated
   Goose config disables `developer` and the preflight reads back `developer_absent`
   (goose-architecture.md §6.4–§6.5). The saved Agent's token budgets (`output_tokens`,
   `context_window`) are carried into Goose's configuration and verified effective, or the run is
   refused (recipe-compatibility.md §4); `max_turns` is not a token limit. The projection is derived data with its own digest; it is never
   saved as a Goose recipe file and never edited by users.
3. **Deterministic structure runs in a new OpenBox Flow executor, not in Goose and not in a model.**
   Start/End bindings, sequential Agent→Agent hand-off, If/Else, Switch, Code, Tool Call, Skill Read and
   pinned Workflow Call execute in the Flow executor (#535, v0.2.2). Each Agent node is one Goose
   session; the executor never runs an Agent loop, never compacts, and never turns a branch into a
   prompt. Provider-free Workflows make zero model requests. This is the **target design**: in 0.2.x
   the Flow executor runs only in the dev experiment, and normal Recipe/Workflow execution stays on its
   current route until a production cutover (#553) decides otherwise.
4. **Versioning.** v0.2.1 changes no schema: dev-experiment Goose Agents are ordinary `schema_version: 1` documents,
   and the engine choice is a PuPu-store engine binding record keyed by resource ID and draft digest
   (#522), because PuPu's store validates documents with `unchain.skeleton` and a new version needs a
   validator owner outside Unchain first. In v0.2.2 #535 introduces `schema_version: 2`, which replaces
   the Agent node's Unchain `kernel` block with an engine-neutral `goose` block and puts the engine
   choice in the document. That is a **scoped redesign of the Agent node**, not of the graph; #535 must
   name the v2 validator's owner before any v2 save. Like the Flow executor, `schema_version: 2` is
   target design; in 0.2.x it is used only by the dev experiment and normal documents are not converted. Version 1 documents remain valid, readable and
   editable throughout. Conversions create new drafts and revisions; nothing rewrites a published
   revision. `schema_version` is the format; the immutable pin is
   `(workflow_id, revision_id, definition_digest)`.
5. **Dev experiment (v0.2.1, #522)** runs on Goose only Agent documents with one Agent node,
   Start→Agent→End, a toolkit pool whose tools the gateway actually serves, and no subagent pool,
   hooks pool, branch, Code, Tool Call, Skill Read or Workflow Call. Anything else is refused for the
   dev experiment before dispatch with a typed reason; it keeps running on its current route.
6. **No silent rerouting.** A failed or Unknown Goose operation is never re-run on Unchain. An active
   run never changes engine. A new engine/environment/policy binding never inherits approvals or
   credentials.

## Rejected alternatives

- **Native Goose recipe as the stored format.** Loses typed ports, exact bindings, deterministic
  If/Switch, Code nodes and revision pins; sub-recipes run in independent sessions, are
  experimental, cannot nest delegation, and are invoked by the model, so order and branch selection
  are not guaranteed ([subrecipes.md#L12-L29](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/documentation/docs/guides/recipes/subrecipes.md#L12-L29)).
  `retry` runs shell commands outside the gateway. We use Goose recipes only as the per-run projection
  of one Agent node, which is exactly what they are good at.
- **Full versioned redesign of the definition format.** Forces every saved user definition through a
  lossy conversion for no execution benefit; the Skeleton v1 graph semantics are already engine-neutral
  except for the Agent node's `kernel` block. Decision 4 is a redesign scoped to that block only.
- **Keep running Skeleton on Unchain's `unchain.skeleton` runtime behind Goose Agent nodes.** Leaves the
  Unchain runtime as a required dependency past v0.3.0 (#551) and keeps two owners for run state.
- **Collapse a Workflow into one Goose session with instructions describing the graph.** Turns
  deterministic routing into model guesses; ruled out by the owner.

## Consequences

- #522 adds the PuPu-store engine binding record and the preflight that reads it; #535 implements the
  Flow executor, `schema_version: 2` and its non-Unchain validator; #533 adds delegation for subagent pools;
  #536 the Skills service for `skill_read`; hooks pools need their own design in #535 (§6 of the
  compatibility page) and are refused until then.
- The built-in Default agent attaches an Explore subagent pool, so Default as shipped cannot run in
  the dev Goose experiment before #533; it keeps its current route for everyone. Default, the hooks
  pool and memory (#531) are listed as items a future production cutover (#553) would have to cover;
  they are not reduced now.
- Goose's recipe schema becomes an interface we generate. A Goose upgrade that changes it is a new
  binding and re-runs the projection golden tests.
