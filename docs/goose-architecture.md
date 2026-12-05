# OpenBox on Goose: architecture, ownership and tool environments

Tracked by [haoxiang-xu/PuPu#549](https://github.com/haoxiang-xu/PuPu/issues/549). Date: 2026-12-03 (America/Vancouver).
Status: **design for review. No runtime, build, model call, login, VM or migration was started for this document.**

**Scope (owner direction, 2026-12-04; [#555 decision](https://github.com/haoxiang-xu/PuPu/issues/555#issuecomment-7420169832), [#522](https://github.com/haoxiang-xu/PuPu/issues/522#issuecomment-7420170920)).**
Goose enters PuPu **only in dev mode**, for real-app verification. Without the explicit dev switch,
PuPu never starts Goose, never migrates and never switches anything. The experiment uses its own dev
profile and its own binding; existing data and sessions are untouched. Normal chat, the original
Default, Agent Builder, Recipe/Workflow, Explore, hooks and FYI/BTW stay on their current routes and
are not reduced or refused because of anything in this document. Every restriction, refusal code and
supported-subset statement below applies **only inside the dev experiment**. A dev-mode PASS is not a
production cutover; production re-qualification is #553 and Unchain removal is #551.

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
3. **Every tool Goose can call in the dev experiment is an OpenBox gateway tool.** Goose's own
   execution routes (the default `developer` builtin, other platform extensions, bundled MCP
   servers, plugin hooks, Recipe retry shell commands, sub-recipes, scheduler, agent-CLI providers,
   auth commands) are switched off through generated config, an environment allowlist and the
   provider allowlist, and checked before the first prompt; if a check fails, the run is refused. MCP approval tests do not count as evidence for those routes (§9).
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
marked `(off)` exist in Goose but are disabled and checked in the dev experiment.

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
    sup[Process supervisor<br/>in-Host; after a Host crash children<br/>are expected to exit on stdin EOF NOT_RUN]
    svc[Host services<br/>workspace, artifacts, credentials,<br/>interaction, process]
    cred[Credential service<br/>SecretRef resolution]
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
  cred -.->|provider key as process env| prov
  cred -.->|per-invocation secrets| svc
  prov -->|HTTPS, allowlisted API provider| llm[(Model provider API)]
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
| Credentials | OpenBox (SecretRef resolution). Tool credentials: injected per invocation into the worker. Provider credential: injected once as a process-scoped environment variable of the Goose process (§6.2) | Goose holds the provider key in memory for its process lifetime | Secrets in Goose config files, `secrets.yaml`, the system keyring, arguments, results, recipes or logs |
| UI state, Builder documents, approval presentation | PuPu | — | PuPu deciding policy on its own |
| Saved Agent/Workflow definitions and revisions | PuPu Skeleton store (existing) | OpenBox freezes a copy at admission | Goose recipe files as the source of truth (decided in ADR-0007, #550) |

### 4.1 Recovery, account identity and session binding per engine

Three recovery stories exist and none borrows another's PASS.

| | Goose (#522, #527) | Existing Codex / Claude engines, same engine (#547 → #509 → #546) | Moving a conversation to another harness (#516, #517) |
| --- | --- | --- | --- |
| Who owns the conversation | Goose session store under the binding's Goose home | The engine CLI's own history (e.g. Codex `rollout` + `thread_history` SQLite) | Source engine keeps its history; the target starts a new binding |
| Account identity | Provider API key resolved by OpenBox per binding; Goose subscription logins are not used on this path | Official account of the engine CLI (API key or subscription login), contract defined by #547 | Target's own identity; never inherits the source's |
| Session binding | `(binding generation, Goose session ID)`; a Goose upgrade or config change is a new generation | `(engine artifact, account identity digest, native session ID, generation)` as in PR #5's generation record | New binding; history crosses only through a versioned projection (#510) |
| What recovery restores | Goose `session/load` restores conversation; OpenBox reconciles invocations by query; Unknown stays Unknown | Same-engine `session/load` of the original native session after full restart (#509), bounded by #547's matrix | Nothing is "resumed": a new run starts with a projected history |
| Approvals across the boundary | Never inherited | Never inherited (PR #5 rejects approvals of a run in flight at restart) | Never inherited |
| Shared interfaces | Invocation core, receipts, supervisor (§5) | Same invocation core and broker; no Goose dependency | Same projection carrier |

Status: PR #5 (Host-only, same-engine, offline fixture) is accepted; official-account capability of
the accepted Host is 0; #547 is the next producer step (0.2.2). Nothing on the Goose side is built.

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
| PuPu chat on Goose (dev mode only) | user with the dev switch on | yes | PuPu → Host API → admission → Goose adapter → `goose acp` → gateway → core |
| Basic Builder Agent run on Goose (dev mode only) | user with the dev switch on | yes | Builder saves a Skeleton Agent → admission projects it into a Goose session (ADR-0007, #550) → same as chat |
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
used in the dev experiment (unstable namespace). This is planning scope for #528; not v0.2.1.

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

Labels per item. **SRC** items were read at `66a0e6c`; none was observed on a packaged binary.
G = `https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906`.

1. **Process start (SRC).** The Host starts `goose acp` with: working directory = an empty,
   Host-owned directory (not the user's workspace; see item 3), which is also the `cwd` the Host sends
   in every ACP `session/new`. Goose loads skills from `<session working_dir>/.agents/skills` and
   `~/.agents/skills` ([ops_skills.rs#L10-L21](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine/ops_skills.rs#L10-L21)), and `HOME` is the Goose home, so with both
   directories empty no workspace or user skill enters Goose's context. The start directory and the
   Goose home are outside the gateway's workspace roots, so no gateway tool can write into them; `GOOSE_PATH_ROOT` = a Host-owned Goose
   home per binding generation ([paths.rs#L40-L41](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/paths.rs#L40-L41));
   no `--with-builtin` and no `--enable-scheduler`; its own process group under the supervisor; and
   an **allowlisted environment only**. Goose reads every config key from an environment variable of
   the same name before its config file ([config/base.rs#L80-L92](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L80-L92),
   [#L773-L775](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L773-L775)),
   so an inherited `GOOSE_MODE`, `GOOSE_PROVIDER`, `GOOSE_ADDITIONAL_CONFIG_FILES`
   ([#L175-L179](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L175-L179))
   or `SECURITY_*` key would override the generated config. Allowlist: `PATH` (fixed value), `HOME`
   (the Goose home), locale, `GOOSE_PATH_ROOT`, `GOOSE_DISABLE_KEYRING=1`, `GOOSE_TELEMETRY_OFF=1`,
   `GOOSE_MODE=approve`, the provider selection keys, the budget keys `GOOSE_MAX_TOKENS` and
   `GOOSE_CONTEXT_LIMIT` taken from the binding (#550's projection maps the saved Agent's
   `output_tokens` and `context_window` onto them), and the one provider credential (item 2).
   Goose also reads a system config at `/etc/goose/config.yaml` (Unix) or `%PROGRAMDATA%\goose\config.yaml`
   ([#L157-L173](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L157-L173));
   preflight refuses if that file exists.
2. **Provider and credential (SRC).** The provider comes from the binding and must be on a
   **named allowlist**. For v0.2.1 it is `openai` and `anthropic`, each with an API key only. Any
   provider whose auth uses a CLI, OAuth or a device flow is excluded; for example `azure` runs the
   `az` CLI to get a token ([providers/azureauth.rs#L156-L157](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/azureauth.rs#L156-L157)).
   Adding a provider to the list is a reviewed change with its own auth check. Agent-CLI and ACP-backed providers are refused:
   `claude_code` spawns the `claude` CLI and can pass `--dangerously-skip-permissions`
   ([providers/claude_code.rs#L334-L362](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/claude_code.rs#L334-L362)),
   and `codex`, `cursor_agent`, `gemini_cli`, `claude_acp`, `codex_acp`, `copilot_acp`, `amp_acp`,
   `pi_acp` and `acp_tooling` likewise run another agent with its own tools outside the gateway.
   Custom providers whose auth runs a command are refused
   ([providers/command_auth.rs#L78-L90](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/command_auth.rs#L78-L90)),
   as is the local-inference provider (it downloads models). The credential is resolved by the
   OpenBox credential service from the binding's SecretRef (for migrated Builder Agents, the Skeleton
   `kernel.profile.credential_ref`, i.e. today's `kernel_profile_auth_v1`) and passed **only as a
   process-scoped environment variable** of the Goose process, which Goose reads before its keyring
   or secrets file (base.rs#L88-L92). `GOOSE_DISABLE_KEYRING=1` keeps Goose away from the user's
   system keychain, which `GOOSE_PATH_ROOT` does not isolate; no `secrets.yaml` is written. Every child
   of Goose would inherit that variable. Prevention is disabling every route that spawns children
   (this section and §9); in the dev experiment Goose should have none, since the gateway is HTTP. The
   supervisor additionally scans the process table and fails the run if it sees a Goose child, but
   that is **after-the-fact detection with blind spots** on macOS: it misses short-lived children and
   children that leave the process group with `setsid`, and any child it does catch already holds
   the provider key. The key never appears in arguments, results, recipes, logs or the Goose home.
   The provider credential path is owned by #523 (0.2.1; recorded by the schedule PM,
   [#523 comment](https://github.com/haoxiang-xu/PuPu/issues/523#issuecomment-7417955153)). Limits
   recorded by the security review: `_goose/unstable/config/read-all` does not show every
   environment-variable effective value ([security review](https://github.com/haoxiang-xu/OpenBox/pull/10#pullrequestreview-6193159559)), so the clean environment, the reported mode and the tool
   list are checked separately; a process scan cannot prove a child never inherited the key; after a
   restart the old gateway token and approvals are invalid; and cleaning up local processes does not
   revoke the provider API key. Offline steps A and B in §13 use a
   loopback fixture provider and do not need it, step C and every real Goose run do. Tool
   credentials (`mcp.*` and similar, §7.6) are a separate, later delivery.
3. **Plugins and hooks (SRC).** Hooks are loaded **once per Goose process**, from the process's
   current directory, when the agent services are built
   ([agents/services.rs#L566-L567](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/services.rs#L566-L567));
   project plugins are `<that dir>/.agents/plugins/*`, enabled by default and written back to config
   ([plugins/discovery.rs#L56-L101](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/discovery.rs#L56-L101),
   [#L123-L150](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/discovery.rs#L123-L150)).
   Starting Goose in an empty Host-owned directory and checking that `<start dir>/.agents/plugins` and
   the Goose home's plugin directory are empty therefore covers hooks for the life of the process; a
   plugin written later into the user's workspace is not loaded by that process. Installed plugins
   can also auto-update via git ([plugins/mod.rs#L131-L135](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/mod.rs#L131-L135));
   with no plugins installed there is nothing to update.
4. **Session extensions (SRC, upstream tests UPS).** `goose acp` with no `--with-builtin` selects
   `developer` as its default builtin ([acp/server.rs#L262-L266](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L262-L266),
   test `requested_builtins_default_to_developer` at #L2858). At `session/new` the session's extensions
   are built by `initial_session_extensions`
   ([#L613-L668](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L613-L668)):
   with a recipe, the recipe's extensions are **added to** the selected builtins (test
   `recipe_extensions_still_load_with_the_builtins`, #L3032), so a recipe alone does not remove
   `developer`. Two levers do: the generated config sets `extensions.developer.enabled: false`, which
   drops the default builtin (test `new_session_mcp_does_not_enable_disabled_default_builtin`, #L2905);
   or, for sessions without a recipe, `_meta.enabledExtensions` is the whole set (tests
   `client_selection_replaces_the_builtins` #L2959, `empty_client_selection_starts_no_extensions` #L2980,
   `client_selection_ignores_configured_extensions_and_request_mcp_servers` #L2998). The Host uses the
   config lever always, plus `enabledExtensions = [{type: mcp, openbox gateway}]` for plain chat; Builder Agents
   pass the projected recipe in `_meta.recipeDeeplink`
   ([acp/server/recipe/mod.rs#L46-L57](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server/recipe/mod.rs#L46-L57))
   with `extensions = [openbox gateway]`. On the recipe path Goose adds no configured extensions,
   plugin MCP servers or ACP `mcpServers`; on the no-recipe path without `enabledExtensions` it would
   add plugin MCP servers from the session working directory (#L660), which is why plain chat always
   sends `enabledExtensions`.
5. **Preflight readback before the first prompt (NOT_RUN).** Named checks, each a typed refusal:
   `developer_absent` and `extensions_equal_gateway` (`_goose/unstable/session/extensions/list`),
   `tools_all_gateway` (`_goose/unstable/tools/list`), `config_matches_generated`
   (`_goose/unstable/config/read-all`), `mode_is_approve` (ACP session mode state),
   `provider_allowlisted`, `no_custom_providers` (the Goose home's `custom_providers` directory is
   empty, [declarative_providers.rs#L22-L23](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/declarative_providers.rs#L22-L23),
   so no declarative provider with a command-based auth can shadow an allowlisted name),
   `no_system_config`, `no_plugins` (item 3), `no_skills` (item 1),
   `no_slash_commands` (config key `slash_commands` absent, §9.1), `budget_effective` (the output and
   context limits the binding requires are the ones Goose applies; see ADR-0007 / recipe-compatibility
   §4 for how this is verified), `permission_store_empty`. The
   extension and tool checks are repeated before **every** prompt, not only the first. The
   last matters because in `approve` mode a tool with a stored user permission `AlwaysAllow` is allowed
   without any prompt ([permission/permission_inspector.rs#L161-L170](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/permission/permission_inspector.rs#L161-L170)).
   These methods are in Goose's `unstable` namespace
   ([custom_requests.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-acp-types/src/custom_requests.rs));
   the Goose version is pinned per binding partly for that reason. The generated config contains, in
   the shape of upstream test #L2905:

   ```yaml
   GOOSE_MODE: approve
   GOOSE_TELEMETRY_ENABLED: false
   extensions:
     developer:
       enabled: false
       type: builtin
       name: developer
   # no other extensions, no slash_commands, no plugins, no SECURITY_* keys
   ```

   The gateway URL and its bearer token travel in the recipe or in `enabledExtensions` and are
   persisted in Goose's session store under the Goose home; the token is per binding generation and
   is revoked by the Host when that generation ends, so a stored copy grants nothing afterwards.
6. **User text starting with `/` or `!` in a dev-mode Goose chat (SRC + NOT_RUN).** Normal chat is unaffected. `/`: Goose trims the text, strips the
   `/`, lowercases the first word and runs a command only if one answers to that name; otherwise the
   text goes to the model unchanged ([oi-kit slash_command.rs#L68-L83](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/slash_command.rs#L68-L83)).
   The Host therefore refuses (`goose_command_prefix`) only when that first word matches a command
   or alias Goose advertises in its ACP available-commands update for the session; any other text,
   such as "/usr/bin/python is missing", passes through. The v0.2.1 allowlist of permitted commands
   is empty. `!`: the bang check fires on any `!` followed by text, even after leading whitespace
   ([bang_command.rs#L14-L21](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/bang_command.rs#L14-L21)), so the Host
   refuses every such message. The cost is that an ordinary message starting with "!" (for example
   "!important: …") is refused on the Goose route and the user has to rephrase it.
7. **Permission answers (SRC; option mapping UPS).** With mode `approve`
   ([GooseMode](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-provider-types/src/goose_mode.rs#L22-L34),
   read from config for new ACP sessions, [new_session.rs#L54](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server/new_session.rs#L54)),
   every tool Goose wants to run produces `session/request_permission` with options
   `allow_always / allow_once / reject_once / reject_always`
   ([acp/server.rs#L1543-L1625](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L1543-L1625);
   unknown option or failed request → `Cancel`, tests #L3443-L3470). The Host answers `allow_once`
   for a gateway tool of the current binding and `reject_once` for anything else, never `*_always`
   (those persist in Goose's permission store). The Host never calls `session/set_mode`. **This answer
   is a guard, not the approval.** The user's decision is taken by the OpenBox core when the call
   reaches the gateway, so the same rule covers non-Goose entries.
8. **Correlation (NOT_RUN).** The gateway's MCP `tools/call` does not carry Goose's ACP `toolCallId`.
   The authority does not depend on pairing: the OpenBox invocation is created at the gateway with
   its own invocation ID, and the approval binds to that. Pairing `(goose session, tool name,
   canonical-arguments SHA-256)` is used only to show Goose's call ID next to the invocation in
   evidence. When pairing is ambiguous or missing, the invocation proceeds under its OpenBox ID and the
   evidence records `goose_call_id: unknown`; nothing fails closed on pairing alone. A call arriving
   at the gateway that the Host did not `allow_once` (e.g. a stale permission) is still subject to
   OpenBox policy and approval.
9. **Cancellation (SRC + NOT_RUN).** PuPu Stop → `session/cancel` and cancel of that session's open
   invocations. Goose's tool future may drop before the worker finishes; the worker's outcome is
   still recorded (possibly `late`) and never re-dispatched. Register the run identity before any await
   ([GOOSE-005](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-005)).
10. **Goose exit, Host shutdown and Host hard crash.** The supervisor runs inside the Host, so it can
   only act while the Host is alive. Three cases, kept apart:
   - *Orderly Host shutdown or Stop (NOT_RUN):* the supervisor signals the Goose and worker process
     groups, waits, and records each group as `exited` only after it observed the exit.
   - *Host hard crash (SIGKILL, panic abort, power loss):* nothing inside the Host runs. The lifecycle
     contract that still holds is **stdin EOF**: the Host owns the write end of each child's stdin, and
     the kernel closes it when the Host dies. `goose acp` reads ACP from stdin
     ([acp/server.rs#L2705-L2723](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L2705-L2723), **SRC**: only the
     wiring); whether its serve loop ends at EOF depends on the external `agent-client-protocol` crate
     and on process shutdown, and whether the process then exits promptly with a provider request or
     tool future in flight is **NOT_RUN**. Both are required #522 tests. OpenBox's own Python and Rust
     workers must exit on stdin EOF (worker protocol rule, §7.3): a stdin watcher that runs
     independently of tool execution, so a worker blocked inside a tool call still notices EOF,
     cancels its invocations, kills their process groups and exits. The Host creates every child's
     stdin pipe close-on-exec, so no sibling process inherits the write end and keeps EOF from
     arriving. Children that left the group (`setsid`) or ignore EOF are not covered.
   - *Next Host start (NOT_RUN):* before writing its own state the Host records, per binding
     generation, each child's PID, process-group ID, start time and binary digest. On restart it looks
     for those exact processes; any still running is signalled and its exit confirmed. If a process
     cannot be found **or** cannot be confirmed gone, its termination is recorded as `unknown`, never
     as `killed`, and every open invocation of that generation becomes `unknown` unless its worker
     answers `query`. No `unknown` call is re-dispatched; session restore and reconciliation are #527.
   No external watchdog is introduced in v0.2.1. If the EOF test fails for the packaged Goose binary,
   #522 must add one (a minimal process outside the Host that holds the lease and kills the group) or
   keep "Goose may outlive a crashed Host" as a declared limitation; it cannot claim the group was
   killed.
   Acceptance cases: Host SIGKILL with Goose idle, with Goose waiting on a provider response, with a
   gateway call in flight, with a worker mid-`invoke` that has a running `shell` child, and with a
   worker child that called `setsid`; each must end with the processes confirmed gone or recorded
   `unknown`, never assumed killed.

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

Lifecycle rule: every worker runs a stdin watcher independent of tool execution (a dedicated thread
or task that never blocks on a tool call). When it sees EOF the worker cancels its open invocations,
kills their process groups and exits. The Host owns the write end of that pipe and creates it
close-on-exec, so a dead Host closes it and no sibling keeps it open.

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

| Tool(s) | Kind | Needs | In the dev experiment (#522)? |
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

## 9. Native Goose execution and egress outside the MCP gateway

Inventory at Goose `66a0e6c`, with the first-path disposition. Every row is **SRC** (read, not run);
the disposition column is **NOT_RUN** until #522 runs its negative case. "Refuse" means the Host stops
before dispatch with a typed reason.

### 9.1 Execution routes

| Route | Evidence | Runs where | Dev experiment |
| --- | --- | --- | --- |
| Default builtin `developer` (shell, file edit/write, tree) selected by `goose acp` when no `--with-builtin` is given; recipe extensions are added to it, not instead of it | [acp/server.rs#L262-L266](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L262-L266), [#L613-L668](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L613-L668), upstream tests at #L2858, #L3032 | in the Goose process; children of Goose | Config `extensions.developer.enabled: false` (upstream test #L2905); readback `developer_absent`; refuse otherwise |
| Other platform extensions (`analyze`, `apps`, `ext_manager`, `scheduler`, `summon`, `tom`, `todo`, `chatrecall`, `summarize`, `code_execution`) | [platform_extensions/mod.rs#L44-L198](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/platform_extensions/mod.rs#L44-L198) | Goose process | Not in the session set on either path (§6.4); readback `extensions_equal_gateway` |
| Bundled builtin MCP servers (`computercontroller`, `memory`, `autovisualiser`, `tutorial`) | [goose-mcp lib.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-mcp/src/lib.rs) | Goose subprocess | No `--with-builtin`; readback |
| Configured, plugin-supplied or ACP-supplied external extensions | [extension_config.rs#L55-L88](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/extension_config.rs#L55-L88), [acp/server.rs#L653-L665](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/acp/server.rs#L653-L665) | Goose subprocess or network | Not added on the recipe path; `enabledExtensions` on chat; generated config has none; readback |
| Plugin hooks (`type: command`) and plugin MCP servers; hooks load once per process from the process cwd | [hooks/mod.rs#L1-L24](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/hooks/mod.rs#L1-L24), [agents/services.rs#L566-L567](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/services.rs#L566-L567) | child of Goose | Start Goose in an empty Host-owned dir; check that dir's `.agents/plugins` and the Goose home plugin dir are empty (§6.3) |
| Recipe `retry.checks` / `retry.on_failure`: `sh -c`, inherited environment, `kill_on_drop` only for the direct child | [agents/retry.rs#L42-L104](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L42-L104), [#L134](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/retry.rs#L134) | `sh` child of Goose | Projection never emits `retry`; imported Goose recipes with `retry` refused (ADR-0007) |
| Sub-recipes / `summon` delegation; child sessions inherit the parent's mode | [summon.rs#L411-L437](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/platform_extensions/summon.rs#L411-L437) | in-process Goose sessions | Never emitted; `summon` not in the set |
| Scheduler | `--enable-scheduler`, `scheduler` extension | Goose | Never enabled |
| Agent-CLI and ACP-backed providers (`claude_code` can pass `--dangerously-skip-permissions`; `codex`, `cursor_agent`, `gemini_cli`, `*_acp`, `acp_tooling`) | [providers/claude_code.rs#L334-L362](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/claude_code.rs#L334-L362) | another agent process with its own tools | Provider allowlist (§6.2); readback `provider_allowlisted` |
| Custom provider auth command | [providers/command_auth.rs#L78-L90](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/command_auth.rs#L78-L90) | child of Goose | Refused (§6.2) |
| Bang command: a prompt starting with `!` calls a tool named `shell` | [oi-kit-agent bang_command.rs#L1-L30](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/bang_command.rs#L1-L30), first operation in [state_machine_builder.rs#L141-L142](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine_builder.rs#L141-L142) | whichever `shell` tool exists | With `developer` absent no unprefixed `shell` should exist (gateway tool naming NOT_RUN); a gateway call would still meet OpenBox policy. Negative case `!echo x` |
| Direct ACP tool call `_goose/unstable/tools/call` | [custom_requests.rs#L100](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose-acp-types/src/custom_requests.rs#L100) | Goose | Only the Host holds the ACP connection and never sends it |
| Persistent `AlwaysAllow` in the permission store bypasses the prompt in `approve` mode | [permission_inspector.rs#L161-L170](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/permission/permission_inspector.rs#L161-L170) | Goose | `*_always` never chosen; `permission_store_empty` |
| Skills loaded every session from `<session cwd>/.agents/skills` and `~/.agents/skills` | [state_machine_builder.rs#L135-L137](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine_builder.rs#L135-L137), [ops_skills.rs#L10-L21](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine/ops_skills.rs#L10-L21) | Goose context (not execution) | Session cwd is the empty start dir and `HOME` the Goose home (§6.1); `no_skills`. PuPu Skills reach Goose only through #536 |
| Slash commands: a prompt starting with `/` runs a command (`/clear`, `/compact`, `/goal`, `/grind`, `/status`, `/doctor`, `/prompt`, `/skills`, one per skill, one per configured recipe). A recipe command enables each of the recipe's extensions mid-session and sets the recipe on the session, after the one-time readback | oi-kit [compaction/mod.rs#L528-L531](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/compaction/mod.rs#L528-L531), [skills/operation.rs#L277-L300](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/oi-kit-agent/src/skills/operation.rs#L277-L300), recipe commands from config key `slash_commands` ([recipe_slash_command.rs#L15-L37](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/slash_commands/recipe_slash_command.rs#L15-L37)), [ops_recipe.rs#L59-L118](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine/ops_recipe.rs#L59-L118) | Goose process; recipe commands can add extensions and a recipe `retry` | Generated config has no `slash_commands` (`no_slash_commands`); Host refuses user text starting with `/` (§6.6); extensions readback repeated before every prompt. Negative cases `/grind`, `/clear`, a recipe command |
| Provider-side built-in tools | final-output operation checks `supports_builtin_tools` | the model provider | Off in provider config or declared per model (#523) |
| Goose compaction model calls | [state_machine_builder.rs#L142-L168](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/agents/state_machine_builder.rs#L142-L168) | provider | Allowed (Goose owns compaction); counted in usage (#539) |

### 9.2 Configuration, secrets and network egress

| Item | Evidence | Dev experiment |
| --- | --- | --- |
| Config keys overridable by environment | [config/base.rs#L773-L775](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L773-L775) | Environment allowlist (§6.1) |
| Extra config files via `GOOSE_ADDITIONAL_CONFIG_FILES`; system config `/etc/goose/config.yaml` | [#L157-L179](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L157-L179) | Variable not passed; `no_system_config`; `config_matches_generated` |
| System keyring | [#L80-L92](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L80-L92), [#L219](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/config/base.rs#L219) | `GOOSE_DISABLE_KEYRING=1`; credential by process env only |
| Telemetry to PostHog | [posthog.rs#L17-L50](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/posthog.rs#L17-L50) | `GOOSE_TELEMETRY_OFF=1` |
| Prompt-injection / command classifier endpoint (`SECURITY_PROMPT_ENABLED`, `SECURITY_*_CLASSIFIER_ENDPOINT`/`_MODEL`/`_TOKEN`) | [security/mod.rs#L47-L61](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/security/mod.rs#L47-L61), [security/scanner.rs#L82-L110](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/security/scanner.rs#L82-L110) | Not configured; keys not in the env allowlist; `config_matches_generated` |
| Local-inference model downloads | [providers/local_inference.rs](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/providers/local_inference.rs) | Provider not allowlisted |
| Plugin auto-update via git | [plugins/mod.rs#L131-L135](https://github.com/aaif-goose/goose/blob/66a0e6ce7c1cbe7da735779adcbf2035144f2906/crates/goose/src/plugins/mod.rs#L131-L135) | No plugins installed |
| Provider API traffic | provider config | The only intended egress; endpoint from the binding |

Process descendants: Goose runs in its own process group; Stop and orderly Host shutdown kill the
group and the supervisor confirms exit; after a Host hard crash see §6.10. A Goose child seen by the supervisor's process scan fails the run;
this is detection with blind spots (short-lived and `setsid` children), not prevention (§6.2). Tool
workers have their own groups; `shell` children join the invocation's group
([GOOSE-006](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-006),
[GOOSE-007](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-007)).
Goose and workers run as the user's OS account; egress is controlled by configuration, not by a
network sandbox.

**Limits of this enforcement.** Readback plus disabled routes plus negative tests prove "the routes
we know are off in this binary". They do not prove the absence of unknown routes, and they do not
stop a process the user runs outside PuPu. A Goose upgrade re-runs this inventory before the new
binary is admitted. OS-level containment and egress enforcement are #520.

## 10. Failure semantics that every path keeps

| Situation | Rule |
| --- | --- |
| Approval wait | Bounded; expires to `denied(expired)`; Goose's MCP timeout for the gateway is set longer than the approval expiry so expiry is decided by OpenBox |
| Old approval | Bound to `(invocation_id, binding_rev, env_rev, policy_rev, args_sha256)`; never reused for another invocation, harness, environment or policy revision; historical receipts never grant authority |
| Headless or disconnected client | Approval-needed calls wait for a client or expire; EOF and missing UI never mean accept ([GOOSE-010](https://github.com/haoxiang-xu/central-workspace/blob/2c4bb704d121294876b7d13b765daa717981efd3/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/repos/goose.md#case-goose-010)) |
| Client disconnect | Run continues; client re-attaches and queries by run/invocation ID |
| Cancel | Stop admission → cancel Goose turn → cancel invocations → wait for outcomes; late outcomes recorded as `late` |
| Worker died after dispatch | `unknown`; downstream steps that depend on it pause; no automatic retry |
| Goose returns an error or Unknown | Shown as such in the dev experiment; **never** re-run through Unchain. The normal route is what PuPu uses whenever dev mode is off |
| Engine/environment/policy change | New binding generation; open approvals invalid; active runs do not switch engine in place |
| Host crash | In-Host supervisor cannot act; children rely on stdin EOF; next start confirms or records termination `unknown` (§6.10); invocations reconciled by query or left `unknown`; no re-dispatch (#527) |

## 11. Environments versus OS isolation

A pinned Python venv or a separate Rust binary separates dependencies. It does not restrict file,
network or process access. Every environment record carries `isolation.requested` and
`isolation.effective`; the dev experiment is `host-process` and PuPu shows that. A definition that requests
isolation the backend cannot provide is refused, not downgraded. The vfkit lab results in
[validation.md](validation.md) stay lab evidence, not a production backend.

## 12. Ticket reconciliation (retain / rewrite / defer)

This is a proposal for Codex and the Agent Builder PM to apply to ticket bodies; this PR does not edit
other tickets. "Retain" keeps scope; "rewrite" names the scope change.

| Ticket | Release | Decision | Note |
| --- | --- | --- | --- |
| #512 baseline | 0.2.1 | retain | Must confirm §1 pins and §8 inventory against the packaged consumer |
| #519 tool environments | 0.2.1 | rewrite | Adopt §7.1 environment record and §7.3 worker protocol as the starting contract |
| #522 Goose dev-mode chat + basic Builder | 0.2.1 | retitled by the schedule PM: dev-mode PuPu GUI verification | First slice in §13; dev-only Builder subset in ADR-0007 §4; closes without waiting for production cutover |
| #523 providers via Goose | 0.2.1 | retain, scope extended (schedule PM, recorded on #523) | Also owns the provider credential path: OpenBox credential service resolves the binding's SecretRef and passes it into the Goose process environment (§6.2). Provider config is part of the binding; provider built-in tools declared (§9) |
| #525 MCP gateway | 0.2.1 | rewrite | Gateway is the only harness door; add the Goose correlation rule (§6.8) and the §9 inventory as its non-MCP companion |
| #526 invocation facts | 0.2.1 | retain | Store shape from §5; no Goose message copies |
| #527 recovery | 0.2.1 | retain | Goose `session/load` + invocation query; never re-dispatch Unknown |
| #539 events/usage | 0.2.1 | retain | Include Goose compaction calls |
| #550 Recipe decision | 0.2.1 | retain | Delivered as ADR-0007 |
| #508 / #510 / #548 | 0.2.1 | retain | Unchanged; #548 stays offline-only; #510 needs a Goose target declaration before it targets Goose |
| #547 official-account Host identity and recovery contract | 0.2.2 | retain | Producer side for existing Codex/Claude engines, not Goose (§4.1); starts from PR #5's mechanism |
| #509 PuPu cold recovery, #546 official-account product acceptance | 0.2.3 | retain | Consume #547's new qualified Host; not Goose (§4.1) |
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

**Goal (dev mode).** With the dev switch on and a separate dev profile, one real Goose session, started from a basic Builder Agent, approves one real retained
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
2. Preflight readback output (§6.5) and the refusal cases in the readiness checklist.
3. Invocation records: two approved, one denied, outcomes and digests; Goose transcript showing the
   two tool results it actually received.
4. Process evidence: Goose and worker process groups gone after Stop and after normal end; the
   Host hard-crash cases of §6.10 confirmed gone or recorded `unknown`.
5. Negative cases: §9 routes each attempted once (default `developer` builtin left enabled, bundled
   builtin requested, plugin in the start dir or Goose home, `/etc/goose/config.yaml` present, an
   inherited `GOOSE_MODE=auto` or `GOOSE_ADDITIONAL_CONFIG_FILES`, a non-allowlisted provider such as
   `claude_code` or `azure`, a stored `AlwaysAllow` permission, a skill in the start dir, a
   `slash_commands` config entry, user prompts `/grind`, `/clear` and `!echo x`, recipe with `retry`, a permission request
   for a non-gateway tool, an ambiguous duplicate call that must still run under its OpenBox
   invocation ID, an unexpected child process of Goose).

This slice is the **first #522 checkpoint**, not the v0.2.1 release outcome. #527 (also v0.2.1)
still owes Goose session restore after disconnect/restart plus invocation reconciliation; the
checkpoint only has to show that a restart leaves open calls `unknown` and never re-dispatches them.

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

## 15. Owner decisions

The earlier D1–D5 were framed as production choices for v0.2.1 (Default on Goose, Goose mode, real
model run, mid-run messages, hooks pool). The owner's dev-only direction **withdraws that framing**:
none of them is an approved production plan, and no current feature changes. What remains is how
the dev experiment behaves:

1. **Default in dev mode.** The original Default stays as it is for everyone. Whether the dev
   experiment offers a Goose agent without Explore is a dev-scope question Codex has put to the
   owner; until answered, the dev slice uses a plain single-Agent Builder definition.
2. **Goose mode in dev mode.** Proposed: `approve` with Host auto-answers (§6.7) and the user's
   decision at the OpenBox core. Pending the owner's confirmation.
3. **Real-model run (§13 step C).** Provider, model and budget are decided separately after steps A
   and B pass; nothing here authorizes a model run.
4. **Mid-run messages and hooks** affect only the dev experiment (queue only; hooks pool refused in
   dev mode). Normal chat FYI/BTW and Builder hooks keep working on their current route.

## 16. Planned contracts

Registered in [contracts.md](contracts.md) as planned, all **NOT_RUN**: BC-048 / SEQ-044 / AC-067
(Goose binding, preflight and gateway-only execution), BC-049 / SEQ-045 / AC-068 (tool environment
and worker protocol), BC-050 / SEQ-046 / AC-069 (shared invocation core across entries).
