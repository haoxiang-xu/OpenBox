# OpenBox on Goose: architecture, ownership and tool environments

Tracked by [haoxiang-xu/PuPu#549](https://github.com/haoxiang-xu/PuPu/issues/549). Date: 2026-12-03 (America/Vancouver).
Status: **design for review. No runtime, build, model call, login, VM or migration was started for this document.**

This page replaces the harness-ownership parts of [platform-architecture.md](platform-architecture.md)
and the "native Rust harness" direction of [architecture.md](architecture.md). Those pages stay as
history; where they disagree with this page, this page wins. The decision record is
[ADR-0006](decisions/0006-goose-native-foundation.md). The Recipe/Workflow decision is ADR-0007, and
the joint #549/#550 readiness table for #522 is `docs/goose-522-readiness.md`; both are delivered in
the #550 documentation PR, which is stacked on this one because the table depends on both decisions.

## 0. How to read the evidence in this page

Every factual claim carries one of these labels.

| Label | Meaning |
| --- | --- |
| **SRC** | We read the pinned source or docs ourselves. Nothing was executed. |
| **UPS** | Upstream has a test for it in the pinned commit, or a merged fix with a test. We did not run it. |
| **OURS** | Our own evidence at a named commit (OpenBox/PuPu tests or CI). |
| **NOT_RUN** | Design intent or an expectation. Needs #522 (or the named ticket) to prove it. |

A **SRC** claim about Goose is not a promise that the packaged Goose binary behaves that way. #522
has to observe it on the exact artifact.

## 1. Pinned baselines

| Item | Pin | Notes |
| --- | --- | --- |
| Goose | [v1.61.1 = `66a0e6ce7c1cbe7da735779adcbf2035144f2906`](https://github.com/aaif-goose/goose/tree/66a0e6ce7c1cbe7da735779adcbf2035144f2906), Apache-2.0, released 2026-11-26 | Latest release on 2026-12-03. Workspace version [1.61.1](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/Cargo.toml#L9). |
| Goose surface we use | `goose acp` (ACP agent server on stdio), [cli.rs#L848-L861](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-cli/src/cli.rs#L848-L861) | The complete product backend: providers, sessions, compaction, permissions. |
| Goose surface we do NOT depend on | `oi-kit-*` crates, e.g. [oi-kit-agent `0.1.0-alpha.15`](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/Cargo.toml#L3) | Alpha library API ("OI Kit"). Goose 1.61.1 itself is built on it; we consume it only through the `goose` binary. Linking it directly needs a separate evidenced decision. |
| First platform | macOS arm64 | Same platform as the accepted Host evidence (PR #5, PR #6 CI). Linux x64 and Windows x64 are NOT_RUN. |
| PuPu production | [v0.2.0 = `d100f006071fc6a99ec95d6fc2f1a484f99f5bbb`](https://github.com/haoxiang-xu/PuPu/tree/d100f006071fc6a99ec95d6fc2f1a484f99f5bbb) | Released 2026-11-26. `main` is at `7f677046`; the Recipe/Skeleton files cited here are unchanged between them except one line in `skeleton_workflow_snapshot.py`. |
| Unchain shipped with PuPu v0.2.0 | [`4276d71a811c1229915843bed60c5b3273dd74a4`](https://github.com/haoxiang-xu/unchain/tree/4276d71a811c1229915843bed60c5b3273dd74a4) | From the v0.2.0 release asset `release-assets.v1.json` (`unchain.source_revision`, artifact `sha256:63165bc1…`). |
| OpenBox Host baseline | [`443c2a731b9054f6928331c98198670f28cbc08e`](https://github.com/haoxiang-xu/OpenBox/tree/443c2a731b9054f6928331c98198670f28cbc08e) (PR #5 merge) | The generic ACP Host and per-chat MCP broker that this design extends. |

The #512 production inventory is not delivered yet. This page binds to the v0.2.0 artifact above;
when #512 lands, any difference it finds is a reason to re-check §8 and §12.

## 2. Decisions in one screen

1. **Goose runs as a separate process, `goose acp`, driven by the OpenBox Host as an ACP client.** It is
   one more harness next to Codex ACP and Claude ACP, through the same Host adapter family
   ([acp_sessions.rs](https://github.com/haoxiang-xu/OpenBox/blob/443c2a731b9054f6928331c98198670f28cbc08e/apps/openbox-host/src/acp_sessions.rs)).
   We do not embed Goose crates, fork Goose, or build a second loop around it.
2. **One owner per fact** (table in §4). Goose owns reasoning, providers, the native session,
   model context and compaction. OpenBox owns Box/environment revisions, processes, enforceable
   policy, credentials/resources and invocation/effect receipts. PuPu owns UI, Builder and control
   presentation.
3. **Every tool Goose can call in the first supported path is an OpenBox gateway tool.** Goose's own
   execution routes (platform extensions, bundled MCP servers, plugin hooks, Recipe retry shell
   commands, sub-recipes, scheduler) are switched off and checked before the first prompt; if the
   check fails, the run is refused. MCP approval tests do not count as evidence for those routes (§9).
4. **Approval authority lives in OpenBox, at the invocation core**, so chat, Builder, direct tool calls
   and listeners share it. Goose's own approval prompt is answered by the Host as a second guard
   (allow once only for exact gateway calls, reject everything else, never "always").
5. **Python and Rust tools run in separately pinned environments behind one tool contract** (§7).
   Retained Python tools keep their code; they get explicit host services (workspace, interaction,
   artifacts, credentials, processes) instead of Unchain's kernel context. No retained tool or
   service may construct an Unchain `Agent`, `KernelLoop`, `ToolExecutionHarness` or `RunState`.
6. **Language separation is not OS isolation.** Until a Box backend is qualified (#520), the first
   path runs as the user's OS account and claims only "no ungoverned Goose route is enabled".

## 3. Complete architecture diagram

Editable source: [goose-architecture.mmd](goose-architecture.mmd). GitHub renders the block below.
Solid arrows are control or calls. Dotted arrows are projections, configuration or evidence. Boxes
marked `(off)` exist in Goose but are disabled and checked in the first path.

```mermaid
flowchart LR
  subgraph PuPu["PuPu (UI owner)"]
    chat[Chat view]
    builder[Agent Builder<br/>Skeleton documents]
    approvals[Approval / question UI]
    evidence[Evidence and usage views]
  end
  tui[OpenTUI / headless client]
  ext[External event source<br/>file watcher, webhook]

  subgraph Host["OpenBox Host (execution owner)"]
    api[Client API<br/>capabilities, start, stop, query, subscribe]
    admit[Admission + binding freeze<br/>harness, env revisions, policy revision]
    inbox[Listener inbox<br/>verify, dedupe, filter, admit]
    flow[Flow executor<br/>Skeleton Workflow v0.2.2 #535]
    core[Invocation core<br/>policy, approval, cancel, receipt, Unknown]
    gw[MCP gateway<br/>per binding, versioned]
    store[(Invocation / receipt /<br/>interaction store #526)]
    sup[Process supervisor<br/>process groups, limits]
    svc[Host services<br/>workspace, artifacts, credentials,<br/>interaction, process]
    acp[Goose adapter<br/>ACP client]
  end

  subgraph Goose["goose acp (reasoning owner)"]
    loop[Agent loop]
    prov[Providers]
    sess[(Native session +<br/>compaction)]
    gclient[MCP client]
    plat["Platform extensions (off)<br/>developer, summon, scheduler, ..."]
    hooks["Plugin hooks (off)"]
    retry["Recipe retry shell (off)"]
  end

  subgraph Py["Python tool environment (pinned)"]
    pyw[Python worker<br/>retained toolkits]
  end
  subgraph Rs["Rust tool environment (pinned)"]
    rsw[Rust worker binaries]
  end
  other[Codex ACP / Claude ACP<br/>other qualified harnesses]

  chat --> api
  builder --> api
  tui --> api
  ext --> inbox
  api --> admit
  inbox --> admit
  admit --> acp
  admit --> flow
  admit -->|direct tool call, no model| core
  flow -->|tool_call / code node| core
  flow -->|agent node| acp
  acp <-->|ACP stdio| loop
  admit --> other
  loop --> prov
  loop --> sess
  loop --> gclient
  gclient -->|MCP| gw
  other -->|MCP| gw
  gw --> core
  core --> pyw
  core --> rsw
  pyw -.-> svc
  rsw -.-> svc
  core --> store
  core -.->|approval / question| approvals
  sup -.-> loop
  sup -.-> pyw
  sup -.-> rsw
  store -.-> evidence
  sess -.->|native history| evidence
```

What the diagram encodes:

- There is exactly one reasoning loop per Agent run, and it is Goose's (or another harness's).
  OpenBox never calls a model; the Flow executor never calls a model; Agent nodes call Goose.
- Direct tool calls and listener actions reach the invocation core without passing through any
  model. That is how "ordinary tools need no model loop" holds.
- The gateway is the only door from any harness into OpenBox tools. Goose's disabled boxes have no
  arrow into the tool environments; §9 says how that is enforced and what remains unproven.

## 4. Ownership: one authoritative owner for each fact

| Fact | Owner | Others may hold | Not allowed |
| --- | --- | --- | --- |
| Agent reasoning, turn order, tool-call proposal | Goose | PuPu displays the projection | A second loop in OpenBox or a Python service |
| Provider selection, streaming, retries to the provider | Goose (provider config fixed by the binding) | Usage projection (#539) | OpenBox re-implementing providers (rust-genai is not used on this path) |
| Native conversation, model context, compaction | Goose session store under the binding's `GOOSE_PATH_ROOT` | A read-only evidence projection | Copying Goose messages into an OpenBox "session" table |
| Box / harness / environment / policy revision | OpenBox | PuPu shows them | Editing a revision in place |
| Process tree of Goose and tool workers | OpenBox supervisor | — | Goose spawning ungoverned children (§9) |
| Tool invocation identity, intent hash, approval, outcome, receipt | OpenBox invocation core | Goose holds its own tool-call ID; we store the mapping | Treating a Goose transcript entry as a receipt |
| Credentials | OpenBox (SecretRef resolution, per-call injection) | — | Secrets in Goose config, arguments, results or logs |
| UI state, Builder documents, approval presentation | PuPu | — | PuPu deciding policy on its own |
| Saved Agent/Workflow definitions and revisions | PuPu Skeleton store (existing) | OpenBox freezes a copy at admission | Goose recipe files as the source of truth (decided in ADR-0007, #550) |

**History versus projection.** Three different records exist, and none is derived by re-running the
others:

1. Goose's native session (messages, compaction state) is the source for "what the model saw".
   OpenBox reads it through ACP (`session/load`, Goose session info) and never writes it.
2. OpenBox's invocation/receipt store is the source for "what was executed, with which arguments
   and environment, and what came back" (#526). It is append-only per invocation.
3. Legacy Unchain history stays as legacy data, read or exported explicitly (#542). It is not the
   storage format for new Goose sessions, and nothing in this design ports Unchain phases, kernel
   deltas or its journal schema. #510's handoff projection remains a one-way, versioned carrier
   from legacy history into a target's input; for Goose it needs its own target declaration.

When Goose compacts, the receipts are untouched; archive lookup into original evidence is #529.

## 5. Entry paths and the shared invocation core

| Entry | Who starts it | Goes through Goose? | Path |
| --- | --- | --- | --- |
| PuPu chat on Goose | user | yes | PuPu → Host API → admission → Goose adapter → `goose acp` → gateway → core |
| Basic Builder Agent run | user | yes | Builder saves a Skeleton Agent → admission projects it into a Goose session (ADR-0007, #550) → same as chat |
| OpenTUI / headless | user or script | optional | Same Host API; headless never auto-approves (`interaction_capability=none` makes approval-needed calls fail closed) |
| Active listener | external event | only if the policy asks for reasoning | source verify → inbox dedupe/filter → admission → either direct tool call or a new Goose prompt |
| Direct tool call | user, Builder test run, Flow executor | no | Host API → core → worker |
| Agent-as-tool / delegation | a parent Agent | yes, child session | gateway tool `delegate` → core starts a child binding with parent identity, budget and cancel scope (#533, v0.2.3) |
| Other harness (Codex/Claude ACP) | user | no (their own loop) | Existing Host route; same gateway and core |

**Listeners.** The inbox keys each event by `(source_id, source_event_id)` and refuses duplicates
before admission. A filter decides `ignore | coalesce | defer | invoke_tool | prompt_agent`.
Admission is recorded separately from dispatch and from consumption, so a crash between them is
visible rather than silently retried. An event never widens the permissions of the binding it
targets. Prompting a running Goose session uses ACP `session/prompt` only when that session is idle;
otherwise the event waits or is refused by policy. Goose's `_goose/unstable/session/steer` is not
used in the first path (unstable namespace). This is planning scope for #528; not v0.2.1.

**One core for every entry.** Each call, whatever the entry, becomes one OpenBox invocation:

```text
admit(caller, binding_rev, env_rev, policy_rev, tool, args) -> invocation_id
  -> policy: allow | needs_approval | deny            (recorded)
  -> approval wait (bounded, expires)                  (recorded; never inherited)
  -> dispatch to worker (intent written BEFORE send)   (recorded)
  -> outcome: completed | failed | denied | cancelled | unknown   (recorded once)
  -> reply to the caller that is still waiting, or record "late"
```

The same record answers Goose (MCP reply), the Flow executor, a listener, or a direct caller. A
result that arrives after its caller stopped waiting is stored as `late` and is never delivered as
the answer to a different call. Cancel first stops admission, then signals the worker, then waits
for the outcome; "cancel requested" is not "stopped".

## 6. Goose adapter: what the Host sends and checks

All of this is **SRC + NOT_RUN** until #522 observes it on the packaged binary.

1. **Isolated Goose home per binding generation.** Start `goose acp` with `GOOSE_PATH_ROOT` set to a
   Host-owned directory ([paths.rs#L40-L41](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/paths.rs#L40-L41)),
   a generated `config.yaml`, no `--with-builtin`, no `--enable-scheduler`. The process runs in its
   own process group under the supervisor.
2. **Session configuration comes from the binding.** For a Builder Agent the Host passes the projected
   Goose recipe in `new_session` `_meta.recipeDeeplink`
   ([recipe/mod.rs in the ACP server](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server/recipe/mod.rs#L46-L57)).
   When a recipe supplies `extensions`, Goose uses exactly that list instead of the configured defaults
   ([config/extensions.rs#L333-L349](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/extensions.rs#L333-L349)),
   so the projection lists only the OpenBox gateway (Streamable HTTP, loopback, per-binding token).
   Plain chat uses the same projection with PuPu's default instructions.
3. **Preflight readback before the first prompt.** Call `_goose/unstable/session/extensions/list` and
   `_goose/unstable/tools/list`
   ([custom_requests.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-acp-types/src/custom_requests.rs#L52))
   and require: the extension set equals `{openbox gateway}`; every tool name is a gateway tool of
   this binding revision. Also require: no plugin directory under the Goose home, no
   `<workspace>/.agents/plugins/`, an empty Goose permission store. Any mismatch refuses the run
   with a reason; nothing is dispatched. These methods are in Goose's `unstable` namespace, which is
   one more reason the Goose version is pinned per binding.
4. **Approval answers.** The generated config sets Goose mode `approve`
   ([GooseMode](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-provider-types/src/goose_mode.rs#L22-L34); new ACP sessions read it from config,
   [new_session.rs#L54](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server/new_session.rs#L54)),
   the Host checks the reported mode and never calls `session/set_mode`. Any tool Goose wants to run then produces an ACP
   `session/request_permission`. Goose offers `allow_always / allow_once / reject_once / reject_always`
   ([acp/server.rs#L1543-L1625](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L1543-L1625)).
   The Host answers `allow_once` only for a gateway tool of the current binding, `reject_once` for
   anything else, and never picks an `*_always` option (those persist in Goose's permission store
   and would outlive the binding). The user's real decision is taken by the OpenBox core when the
   call reaches the gateway, so one approval covers each call and the same rule applies to non-Goose
   entries. Upstream maps an unknown option or a failed request to `Cancel`
   ([tests at #L3443-L3470](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L3443-L3470), **UPS**).
5. **Correlating Goose's call with the gateway call.** The gateway receives an MCP `tools/call`
   without Goose's ACP `toolCallId`. The Host pairs them by `(goose session, tool name,
   canonical-arguments SHA-256)` with at most one unpaired permission per key, the way the current Host
   matches Claude permission requests by tool title and raw input. An ambiguous pairing (same tool and arguments twice in flight)
   is refused and both calls fail closed. **NOT_RUN; it is the riskiest interface assumption here.**
6. **Cancellation.** PuPu Stop → Host sends ACP `session/cancel` and cancels open invocations of that
   session in the core. Goose's tool future may drop before the worker finishes; the worker's
   outcome is still recorded (possibly `late`) and never re-dispatched. Upstream lesson: register the
   run identity before any await so an early cancel is not lost
   ([GOOSE-005](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-005)).
7. **Goose process exit or Host crash.** Supervisor kills the Goose process group. Open invocations
   become `unknown` unless the worker still answers a `query` by invocation ID. Goose session restore
   (`session/load`) and reconciliation are #527; this document only fixes that a restored session never
   re-dispatches an `unknown` call by itself.

## 7. Tool and environment contract (minimum, versioned)

### 7.1 Environment revision

An environment is immutable once admitted. Python and Rust environments are separate objects and
are pinned independently; one binding may reference several.

```json
{
  "schema": "openbox.tool_environment.v1",
  "environment_id": "env.python.core",
  "revision": "sha256:…",               // digest of everything below
  "language": "python",                 // or "rust"
  "platform": "darwin-arm64",
  "runtime": { "python": "3.12.x", "executable_sha256": "…" },   // rust: { "target": "aarch64-apple-darwin" }
  "closure": { "lock_kind": "uv.lock", "lock_sha256": "…", "closure_sha256": "…" },  // rust: Cargo.lock + binary sha256
  "entrypoint": ["python", "-I", "-m", "openbox_py_worker"],     // rust: the worker binary path inside the env
  "host_services": ["workspace", "interaction"],
  "tools": [ { "name": "write", "descriptor_sha256": "…" } ],
  "isolation": { "requested": "none", "effective": "host-process" }
}
```

Host-global interpreters or binaries are never picked implicitly; a missing or changed closure
refuses admission. `isolation.effective` is reported by the backend, not by the definition.

### 7.2 Discovery versus execution authority

`describe` returns descriptors only. A descriptor grants nothing. Execution authority comes from the
binding (which tools, which environments) plus the policy revision plus, where required, a live
approval. Goose sees tools only through the gateway's `tools/list` for that binding.

### 7.3 Worker protocol (Host ↔ worker, JSON lines on stdio)

Same protocol for Python and Rust workers. One worker process per environment per binding generation.

| Message | Direction | Fields (all required unless noted) |
| --- | --- | --- |
| `describe` | Host → worker | — ; reply: descriptors (name, input schema, result schema, effect class `read\|write\|exec\|network`, declared host services) |
| `invoke` | Host → worker | `invocation_id`, `caller` {kind, id}, `binding_rev`, `env_rev`, `policy_rev`, `approval_ref` (nullable), `tool`, `arguments`, `artifact_refs`, `deadline_ms` |
| `question` | worker → Host | `invocation_id`, `question_id`, structured prompt; Host answers with `answer` or `declined` / `expired` (never a default accept) |
| `service` | worker → Host | host-service request (§7.5) bound to `invocation_id` |
| `outcome` | worker → Host | `invocation_id`, `status` `completed\|failed`, `result` or typed `error`, `result_sha256`, `artifact_refs` |
| `cancel` | Host → worker | `invocation_id`; worker replies with a final `outcome` or `cancelled` |
| `query` | Host → worker | `invocation_id`; reply: `running\|completed\|failed\|cancelled\|unknown_to_worker` |

Typed errors: `invalid_arguments`, `denied`, `unavailable`, `timeout`, `cancelled`, `host_service_failed`,
`internal`. A worker that dies after `invoke` and before `outcome` leaves the invocation **Unknown**; the
Host never re-sends it. Arguments are frozen at admission; approval is bound to their SHA-256.

### 7.4 Real example: retained Python tool `core.write`

The tool code is Unchain's builtin `CoreToolkit.write`
([core.py#L84-L92](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/toolkits/builtin/core/core.py#L84-L92),
backend [coding_backend.py#L333](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/toolkits/builtin/core/coding_backend.py#L333)).
What it needs from its old host and what replaces it:

| Old dependency (Unchain) | Where | Replacement |
| --- | --- | --- |
| `workspace_roots` given to the toolkit constructor | `BuiltinToolkit.__init__` | `workspace` service: roots frozen in the binding |
| "Existing files must be fully read first", tracked per `session_id` from the kernel execution context | [coding_backend.py#L108-L119](https://github.com/haoxiang-xu/unchain/blob/4276d71a811c1229915843bed60c5b3273dd74a4/src/unchain/toolkits/builtin/core/coding_backend.py#L108-L119) | `workspace` service read-snapshot store keyed by OpenBox binding + Goose session, shared by `read` and `write` in the same environment |
| `requires_confirmation=True` and `confirmation_resolver` | toolkit registration | Policy: `effect_class=write` → `needs_approval`; the resolver's text becomes the approval summary |
| `history_*_optimizer` (shrinks old results in Unchain context) | toolkit registration | Dropped. Goose owns context and compaction. |
| Called through `ToolExecutionHarness` with a synthetic `RunState` | PuPu WIP bridge `route_openbox_tools.py` (unpublished local snapshot) | Not allowed on the Goose path. The Python worker calls the toolkit method directly. |

Descriptor as served by the gateway (shape, not a frozen schema):

```json
{ "name": "write", "environment": "env.python.core", "effect_class": "write",
  "input_schema": { "type": "object", "required": ["path", "content"],
    "properties": { "path": {"type": "string"}, "content": {"type": "string"} } },
  "host_services": ["workspace"] }
```

### 7.5 Real example: new Rust tool bound to its own environment

The first Rust tool is `file_sha256` (read a workspace file, return its SHA-256 and size). It is new
code in the Rust environment `env.rust.core` with its own `Cargo.lock` and binary digest, and it
reuses the existing Host `sha256_bytes` callable logic. It is read-only, but in the first binding the
policy still marks it `needs_approval`, so approve and deny are exercised on both languages through
the same core.

Both tools appear in one gateway `tools/list`. Goose cannot tell which language implements which;
the invocation record says exactly which environment revision ran it.

### 7.6 Host services

| Service | Provides | Used by (retained tools) |
| --- | --- | --- |
| `workspace` | roots, path canonicalization, read-snapshot store | read, write, edit, glob, grep, lsp, plan.* |
| `interaction` | structured questions, approval display | ask_user_question; any tool that asks |
| `artifact` | store/fetch large results by reference (16 KB inline limit stays a policy value) | web_fetch, shell output, large reads |
| `credential` | resolve a logical SecretRef for one invocation; inject via env or stdin; never in arguments, results or logs | MCP toolkits (`mcp.*`), agent_reach, web tools with keys |
| `process` | spawn under the supervisor in the invocation's process group, background task handles, kill tree | shell, lsp, skill scripts |

## 8. Legacy tool inventory and what each one needs

Source: Unchain `4276d71a` builtin toolkits and PuPu v0.2.0 server toolkits. Python stays a supported
tool language; extraction from the Unchain package is #543 (v0.2.4).

| Tool(s) | Kind | Needs | First path (#522)? |
| --- | --- | --- | --- |
| `core.read`, `core.write` | tool | workspace (+ read-snapshot) | **yes**, Python checkpoint |
| `core.edit`, `core.glob`, `core.grep` | tool | workspace | v0.2.1 after the checkpoint |
| `core.lsp` | tool | workspace, process (language servers) | later in v0.2.1 or v0.2.2 |
| `core.shell` | tool | process (background tasks, kill tree), workspace | after process service qualification |
| `core.web_fetch` | tool | network (declared), artifact | v0.2.1 candidate |
| `core.ask_user_question` | interaction, not an effect | interaction | yes, as an OpenBox question, not a tool effect |
| `plan.*` | tool | workspace storage | v0.2.2 |
| `agent_reach.*` | tool | external binary, network | later |
| `mcp.*` (PuPu MCP toolkits, credential vault) | tool | credential, process/HTTP | later; credential service first |
| `system.memory_v2` | service-backed tool | memory service, today built on Unchain memory manager | #531 (v0.2.2) |
| `builtin.computer` (computer control) | tool | OS automation, separate qualification | #272 |
| Workflow-as-tool, `skill_read`, skill scripts | service-backed | Skills service, Flow executor | #536 / #535 |
| `delegate_to_subagent`, `handoff_to_subagent`, `spawn_worker_batch` | **agent delegation** | child binding, parent identity, budget, cancel scope | #533 (v0.2.3) |

Delegation entries are not "tools that need a service"; they start another Agent run, so they are
modeled as explicit delegation, never as a hidden loop inside a tool.

## 9. Native Goose execution that bypasses the MCP gateway

Inventory at Goose `66a0e6c` (**SRC**), and the first-path disposition. "Refuse" means the Host stops
before dispatch with a typed reason.

| Route | Evidence | Runs where | First path |
| --- | --- | --- | --- |
| Platform extensions enabled by default: `developer` (shell, edit, write, tree), `analyze`, `apps`, `ext_manager`, `scheduler`, `summon`, `tom`; off by default: `todo`, `chatrecall`, `summarize`, `code_execution` | [platform_extensions/mod.rs#L44-L198](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/platform_extensions/mod.rs#L44-L198) | inside the Goose process; children of Goose | Not listed in the projected recipe's `extensions`; readback must show none; refuse otherwise |
| Bundled builtin MCP servers (`computercontroller`, `memory`, `autovisualiser`, `tutorial`) | [goose-mcp lib.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-mcp/src/lib.rs), `--with-builtin` | Goose subprocess | Never passed; readback; refuse otherwise |
| Configured or ACP-supplied external extensions (`stdio`, `streamable_http`) | [extension_config.rs#L55-L88](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/extension_config.rs#L55-L88) | Goose subprocess or network | Generated config has none; Host sends no `mcpServers` except the gateway; readback |
| Plugin hooks (`type: command`) from user plugins and project `<workspace>/.agents/plugins/`; newly found plugins are enabled and written back to config | [hooks/mod.rs#L1-L24](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/hooks/mod.rs#L1-L24), [plugins/discovery.rs#L64-L75](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/discovery.rs#L64-L75), [#L123-L150](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/discovery.rs#L123-L150) | `sh` child of Goose | Refuse if the Goose home has plugins or the workspace has `.agents/plugins/`; gateway write tools deny paths under `.agents/` and `.config/goose/`; re-checked before every prompt. When Goose loads hooks during a session is **not** established; #522 must test a mid-session plugin write |
| Plugin MCP servers | [plugins/mcp_servers.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/mcp_servers.rs) | Goose subprocess | Same as plugin hooks |
| Recipe `retry.checks` and `retry.on_failure`: `sh -c`, inherits the environment, `kill_on_drop` only for the direct child | [agents/retry.rs#L42-L104](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L42-L104), [#L134](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L134) | `sh` child of Goose | The projection never emits `retry`; an imported Goose recipe with `retry` is refused (ADR-0007) |
| Sub-recipes / summon delegation; child sessions inherit the parent's Goose mode | [summon.rs#L411-L437](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/platform_extensions/summon.rs#L411-L437) | in-process Goose sessions | Never emitted; `summon` not enabled |
| Scheduler (scheduled recipes) | `--enable-scheduler`, `scheduler` extension | Goose | Never enabled |
| Bang command: a user prompt starting with `!` calls a tool named `shell` directly | [oi-kit-agent bang_command.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/bang_command.rs#L1-L30), first operation in [state_machine_builder.rs#L139-L141](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine_builder.rs#L139-L141) | whichever `shell` tool exists | With `developer` off, no unprefixed `shell` should exist (MCP tools are expected to be extension-prefixed; **NOT_RUN**); a gateway shell call would still meet OpenBox policy. #522 negative case: `!echo x` dispatches nothing |
| Direct ACP tool call `_goose/unstable/tools/call` | [custom_requests.rs#L100](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-acp-types/src/custom_requests.rs#L100) | Goose | Host never sends it; only the Host speaks ACP to this process |
| Persistent "always allow / always deny" | ACP options above | Goose permission store | Never selected; store must be empty at preflight |
| Provider-side built-in tools (e.g. server web search) | `supports_builtin_tools` in the final-output operation | the model provider | Disabled in the provider config or declared per model (#523) |
| Goose's own compaction model calls | [state_machine_builder.rs#L142-L167](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine_builder.rs#L142-L167) | provider | Allowed (Goose owns compaction); counted in usage (#539) |

Process descendants: Goose is started in its own process group; Stop and Host shutdown kill the
group, then the supervisor confirms exit. Tool workers have their own groups; `shell` children join the
invocation's group (upstream lesson [GOOSE-006](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-006):
dropping a future does not end a process tree; [GOOSE-007](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-007)
for stderr drain). Effective permissions: Goose and workers run as the user's OS account; the
gateway's path checks are application-level, not containment.

**Limits of this enforcement.** Preflight readback plus disabled routes plus negative tests prove
"the routes we know are off in this binary". They do not prove the absence of unknown routes in Goose,
and they do not stop a process the user runs outside PuPu. A Goose upgrade re-runs this inventory
before the new binary is admitted. OS-level containment is #520.

## 10. Failure semantics that every path keeps

| Situation | Rule |
| --- | --- |
| Approval wait | Bounded; expires to `denied(expired)`; Goose's MCP timeout for the gateway is set longer than the approval expiry so expiry is decided by OpenBox |
| Old approval | Bound to `(invocation_id, binding_rev, env_rev, policy_rev, args_sha256)`; never reused for another invocation, harness, environment or policy revision; historical receipts never grant authority |
| Headless or disconnected client | Approval-needed calls wait for a client or expire; EOF and missing UI never mean accept ([GOOSE-010](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-010)) |
| Client disconnect | Run continues; client re-attaches and queries by run/invocation ID |
| Cancel | Stop admission → cancel Goose turn → cancel invocations → wait for outcomes; late outcomes recorded as `late` |
| Worker died after dispatch | `unknown`; downstream steps that depend on it pause; no automatic retry |
| Goose returns an error or Unknown | Shown as such; **never** re-run through Unchain. A legacy route is a user choice made before admission |
| Engine/environment/policy change | New binding generation; open approvals invalid; active runs do not switch engine in place |
| Host crash | Goose group killed; invocations reconciled by query or left `unknown`; no re-dispatch (#527) |

## 11. Environments versus OS isolation

A pinned Python venv or a separate Rust binary separates dependencies. It does not restrict file,
network or process access. Every environment record carries `isolation.requested` and
`isolation.effective`; the first path is `host-process` and PuPu shows that. A definition that requests
isolation the backend cannot provide is refused, not downgraded. The vfkit lab results in
[validation.md](validation.md) stay lab evidence, not a production backend.

## 12. Ticket reconciliation (retain / rewrite / defer)

This is a proposal for Codex and the Agent Builder PM to apply to ticket bodies; this PR does not edit
other tickets. "Retain" keeps scope; "rewrite" names the scope change.

| Ticket | Release | Decision | Note |
| --- | --- | --- | --- |
| #512 baseline | 0.2.1 | retain | Must confirm §1 pins and §8 inventory against the packaged consumer |
| #519 tool environments | 0.2.1 | rewrite | Adopt §7.1 environment record and §7.3 worker protocol as the starting contract |
| #522 Goose chat + basic Builder | 0.2.1 | retain, gated | First slice in §13; Builder subset in ADR-0007 §4 |
| #523 providers via Goose | 0.2.1 | retain | Provider config is part of the binding; provider built-in tools declared (§9) |
| #525 MCP gateway | 0.2.1 | rewrite | Gateway is the only harness door; add the Goose correlation rule (§6.5) and the §9 inventory as its non-MCP companion |
| #526 invocation facts | 0.2.1 | retain | Store shape from §5; no Goose message copies |
| #527 recovery | 0.2.1 | retain | Goose `session/load` + invocation query; never re-dispatch Unknown |
| #539 events/usage | 0.2.1 | retain | Include Goose compaction calls |
| #550 Recipe decision | 0.2.1 | retain | Delivered as ADR-0007 |
| #508 / #510 / #548 | 0.2.1 | retain | Unchanged; #510 needs a Goose target declaration before it targets Goose |
| #509 / #547 official CLI cold recovery | unscheduled | retain as-is | Separate from Goose |
| #511 native archive tool (PR #9) | unscheduled | defer | Keep source; archive lookup for Goose moves to #529 |
| #513 shared Host/TUI | unscheduled | rewrite | "Native harness" becomes "Goose and other ACP harnesses" |
| #514 / #515 | unscheduled | retain | Apply to Goose as one harness |
| #520 isolation | unscheduled | retain | Required before any isolation claim |
| #521 / #540 / #541 Box callable/export | unscheduled | retain | Use the same core and environment records |
| #524 models.dev | unscheduled | defer | Goose owns provider catalogs on this path; keep for OpenBox-owned boundaries only |
| #528 listener | unscheduled | retain | §5 listener rules |
| #529 / #530 / #532 evidence, compaction | 0.2.2 / 0.2.4 | retain | Goose compaction; OpenBox receipts and archive lookup |
| #531 memory, #536 Skills, #538 workspaces/artifacts | 0.2.2 | retain | Host services in §7.6 |
| #533 delegation | 0.2.3 | retain | Gateway `delegate` tool, child binding, no summon |
| #534 jobs, #537 personas, #542 state | 0.2.3 | retain | — |
| #535 Recipe/Workflow execution | 0.2.2 | retain | Flow executor per ADR-0007 |
| #543 Python tool extraction | 0.2.4 | retain | Removes the transitional `unchain` import from the Python worker |
| #553 / #551 | 0.2.4 / 0.3.0 | retain | — |
| Old native line (M1–M7, C01–C20, P0–P9 in OpenBox#2) | — | historical | PR #3/#4 results stay as bounded evidence; no new native loop/provider/summary work |

Accepted checkpoints that stay valid and are reused, not redone: PR #5 cold recovery (Host-only),
PR #3 identifier/model-transport and PR #4 Trim (bounded native evidence), #135/#423 Claude/Codex
integrations, #508 CI evidence (PR #6, under review), #510 projection (PR #8, under review).

## 13. First #522 qualification slice

**Goal.** One real Goose session, started from a basic Builder Agent, approves one real retained
Python tool call and one Rust tool call, denies one, gets actual results back, and finishes the task.

Fixed inputs the slice must name before it runs: Goose artifact (release asset name + SHA-256 for
macOS arm64), Host commit and binary SHA-256, Python environment revision (interpreter digest, lock
digest, worker package digest, retained `unchain` wheel digest while #543 is open), Rust environment
revision (Cargo.lock digest, binary digest), PuPu consumer commit and packaged app digest, policy
revision, Builder definition revision and its projection digest.

Scenario: workspace with `README.md`. Agent instructions: "Write the SHA-256 of README.md into
notes/hash.txt." Expected calls: Rust `file_sha256(README.md)` → approve → Python `write(notes/hash.txt,
<hash>)` → approve → Goose answers. Deny variant: deny `write` → no file exists, Goose reports it.
Independent check: the test recomputes the hash and reads the file itself.

Evidence required (each item tied to the exact artifacts above):

1. Consumer provenance: PuPu Main and Host versions actually loaded; the Goose binary path and digest
   the supervisor started; the actual Python interpreter, `sys.path` and imported module files of the
   worker; Rust binary digest. An env var or a Git SHA alone is not enough.
2. Preflight readback output (§6.3) and the refusal cases in the readiness checklist.
3. Invocation records: two approved, one denied, outcomes and digests; Goose transcript showing the
   two tool results it actually received.
4. Process evidence: Goose and worker process groups gone after Stop and after normal end.
5. Negative cases: §9 routes each attempted once (developer tool present, plugin dir present,
   recipe with `retry`, `!echo`, foreign tool in a permission request, ambiguous duplicate call).

Checkpoint order:

| Step | Model | Authorization |
| --- | --- | --- |
| A. Offline: Goose with a local fixture provider (OpenAI-compatible loopback stub) scripted to request the two tools | none | none needed; no credentials |
| B. Offline consumer: same through the packaged PuPu app | none | none needed |
| C. One real-model run of the same scenario, bounded (≤ 20 requests, fixed model, fixed budget) | real provider | **requires HAOXIANG's explicit authorization naming provider, model and budget** |

Step C does not start until A and B pass on the same artifacts. A changed artifact restarts at A.

## 14. Behavior differences we accept (not Unchain parity)

| Area | Unchain today | On Goose |
| --- | --- | --- |
| Context shrinking | Per-tool `history_*_optimizer`, PuPu Context V2 | Goose compaction; per-tool optimizers dropped |
| Approvals | Toolkit `requires_confirmation` + resolver inside the kernel | OpenBox policy; resolver text reused as summary |
| Delegation | Unchain subagent tools, worker batches | #533 gateway delegation; until then not on the Goose route |
| Memory | Memory V2 through Unchain modules | #531; not on the first Goose route |
| Max iterations | `max_iterations` | Goose `settings.max_turns` ([recipe/mod.rs#L111](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/recipe/mod.rs#L111)); semantics differ (turns vs iterations) |
| Session storage | Unchain journal / PuPu stores | Goose session store; no conversion of old chats (#542) |

## 15. Decisions that belong to HAOXIANG

Recommendations are marked; work proceeds on the recommendation unless told otherwise.

1. **Default agent on Goose in v0.2.1.** The built-in Default attaches the Explore subagent pool. Goose
   delegation is #533 (v0.2.3). *Recommended:* in v0.2.1 Default keeps its current route; Goose is
   offered for Agents without a subagent pool. Alternative: a Goose variant of Default without Explore.
2. **Goose mode in the first path.** *Recommended:* `approve` with Host auto-answers (§6.4), user approval
   at the OpenBox core. Alternative `auto` relies on the extension readback alone.
3. **Real-model checkpoint (§13 step C).** Needs a named provider, model and budget from you.

## 16. Planned contracts

Registered in [contracts.md](contracts.md) as planned, all **NOT_RUN**: BC-048 / SEQ-044 / AC-067
(Goose binding, preflight and gateway-only execution), BC-049 / SEQ-045 / AC-068 (tool environment
and worker protocol), BC-050 / SEQ-046 / AC-069 (shared invocation core across entries).
