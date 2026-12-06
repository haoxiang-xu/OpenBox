# #522 Goose dev-mode implementation plan and interface baseline

Ticket: [haoxiang-xu/PuPu#522](https://github.com/haoxiang-xu/PuPu/issues/522). Handoff:
[#522 comment 7432227384](https://github.com/haoxiang-xu/PuPu/issues/522#issuecomment-7432227384).
Consumer seam: [#522 comment 7432308302](https://github.com/haoxiang-xu/PuPu/issues/522#issuecomment-7432308302).
Design inputs (accepted and merged): [goose-architecture.md](goose-architecture.md),
[ADR-0006](decisions/0006-goose-native-foundation.md), [ADR-0007](decisions/0007-recipe-execution-on-goose.md),
[recipe-compatibility.md](recipe-compatibility.md), [goose-522-readiness.md](goose-522-readiness.md).

This is slice S0. It changes no code. It fixes the source baselines, says what is reused and what is
new, freezes the versioned dev interfaces as JSON Schemas in [schemas/goose-dev/](schemas/goose-dev/),
maps the Builder consumer seam onto the existing contracts, and lists the slices with their tests.

**Scope rule for every slice.** Goose runs only in PuPu dev mode, behind an explicit switch, with its
own dev profile, storage namespace and binding. With the switch off no Goose process starts and normal
chat, the original Default, Agent Builder, Recipe/Workflow, Explore, hooks and FYI/BTW keep their
current routes and data. Every refusal in this plan applies to the dev experiment only. A dev PASS is
not a production cutover (#553).

## 1. Source baselines

| Input | Fixed value | How it was read |
| --- | --- | --- |
| OpenBox Host integration line | `claude/openbox-c1-host-baseline` @ `6a72c36efdca3e5af656e8afcced643eb6bf5795` (merge of PR 8) | `git log`, this branch `claude/goose-dev-522` starts there |
| Goose | v1.61.1, commit `66a0e6ce7c1cbe7da735779adcbf2035144f2906`; macOS arm64 asset `goose-aarch64-apple-darwin.tar.bz2` (52,080,709 bytes per the release listing) | `gh release view v1.61.1 -R aaif-goose/goose`. **Not downloaded.** The download needs the owner's approval; the asset SHA-256 is recorded when it is fetched |
| Unchain (retained Python tool code, #543 transitional) | `4276d71a811c1229915843bed60c5b3273dd74a4` (the commit PuPu v0.2.0 shipped) | `git cat-file` in the local Unchain clone |
| PuPu consumer base | remote `dev` @ `ddfebe312e6b32d9ca89adefccd14372e8375331` | `git fetch`; the consumer branch starts there in its own directory |
| PuPu local main checkout | `30b3d00`, dirty WIP | **Not used** as a base and not modified |
| Existing PuPu ↔ Host bridge | untracked WIP of the `pupu-cli-integration` participant in a separate checkout (`electron/main/services/openbox/`, branch `codex/openbox-cli-model-tags`, not pushed) | `git status`; not read into this branch, not copied, not modified. Publication requested in the `openbox` channel (message 68) |

Platform for the experiment: macOS arm64 only (same as the existing ACP Host routes, which are
compiled only for `target_os = "macos", target_arch = "aarch64"`).

## 2. Reuse map

Reused as is or by extraction (no behaviour change for existing routes):

| Existing piece | File | Used for |
| --- | --- | --- |
| Loopback HTTP MCP endpoint with exact `Host`, no `Origin`, one bearer `Authorization`, JSON-RPC framing checks | `apps/openbox-host/src/generic_broker.rs` (`mcp`) | The Goose gateway's request checks. The gateway is a new module because the generic broker hands execution to PuPu Main (claim/complete); the Goose gateway executes in OpenBox workers through the invocation core |
| ACP stdio JSON-RPC client and child supervision | `apps/openbox-host/src/acp_process.rs` | Talking to `goose acp` (requests, notifications, `session/request_permission` callbacks) |
| Host bootstrap (endpoint + token on stdout), Bearer-checked control routes | `apps/openbox-host/src/transport.rs` | Mounting the dev routes, only in dev mode |
| `sha256_bytes` callable logic | `apps/openbox-host/src/tool_lab.rs` | The Rust `file_sha256` tool body |
| Unchain `CoreToolkit.read` / `.write` | Unchain @ `4276d71a`, `toolkits/builtin/core` | The Python `core.read` / `core.write` tool bodies, called directly; no Agent, KernelLoop, ToolExecutionHarness or RunState |
| PuPu Test Run controller (save-before-start, edit token, request identity, read-only polling, explicit respond/cancel) | PuPu `use_builder_test.js` @ `ddfebe31` | The dev Builder run view, through a separate dev API and validator |

Not reused: `acp_sessions.rs` (4,131 lines, Claude/Codex-specific session state). Goose gets its own
small session module so the existing qualified routes keep their exact behaviour.

Not touched: the normal Test Run contract `pupu.builder-test.v1` / `v4` events, its Main and
frontend validators, and #135/#423 routes. The dev consumer uses its own closed schema (§4.3).

## 3. Components and ownership

| Component | Repo / path (new unless noted) | Owner | Slice |
| --- | --- | --- | --- |
| Tool environment records | OpenBox `apps/openbox-host/src/goose_dev/env.rs` | Claude | S1 |
| Worker supervisor | OpenBox `apps/openbox-host/src/goose_dev/worker.rs` | Claude | S1 |
| Python worker `openbox_py_worker` | OpenBox `workers/python/` (stdlib-only package; the environment's lock of record is Unchain's own `uv.lock` at the pinned commit, built offline by `build_env.py`) | Claude | S1 |
| Rust worker `openbox-rs-worker` (`file_sha256`) | OpenBox `workers/rust/` (own Cargo workspace and `Cargo.lock`) | Claude | S1 |
| Invocation core (BC-050) | OpenBox `apps/openbox-host/src/goose_dev/core.rs` | Claude | S1 |
| Goose gateway (MCP over loopback HTTP) | OpenBox `apps/openbox-host/src/goose_dev/gateway.rs` | Claude | S1 |
| Goose process adapter, generated config, preflight readback, one-shot guard | OpenBox `apps/openbox-host/src/goose_dev/adapter.rs` | Claude | S2 |
| Loopback fixture provider (OpenAI-compatible, scripted) | OpenBox `apps/openbox-offline-fixture/goose_provider.py` | Claude | S2 |
| Agent node → ephemeral recipe projection, Builder preflight | OpenBox `apps/openbox-host/src/goose_dev/projection.rs` | Claude | S3 |
| Dev Host routes `/v1/dev/goose/*` | OpenBox `transport.rs` (mounted only with `--dev-goose`) | Claude | S2/S3 |
| Dev switch, dev profile and namespace, Main admission, engine binding record | PuPu `electron/main/services/goose_dev/`, store record next to the Skeleton store | Claude; Builder CO reviews | S4 |
| Dev Builder run view (approval, results, terminal state) | PuPu `src/COMPONENTs/agents/.../goose_dev/` | Claude; Builder CO reviews | S4 |
| PuPu ↔ Host transport | reuse the `pupu-cli-integration` bridge once published; otherwise a minimal dev-only Main client with the same request framing | pupu-cli-integration / Claude | S4 |
| Credential delivery for real providers | — | #523 | not in S0–S5 |

## 4. Frozen dev interfaces (v1)

All schemas are in [schemas/goose-dev/](schemas/goose-dev/). They are closed (`additionalProperties:
false`). **No sample in this slice is hand-written evidence.** Each later slice produces its samples
from the real code path (actual worker processes, actual Host, later actual Goose) and its tests
validate them against these schemas; a sample that does not come from that path is labelled
`fake-protocol` and never counts as runtime evidence.

### 4.1 Worker protocol and environment (BC-049)

- [`tool-environment.v1.schema.json`](schemas/goose-dev/tool-environment.v1.schema.json):
  `openbox.tool_environment.v1`, as in goose-architecture.md §7.1. `revision` is the SHA-256 of the
  canonical JSON of every other field.
- [`worker-message.v1.schema.json`](schemas/goose-dev/worker-message.v1.schema.json):
  `openbox.worker.v1` JSON lines, `describe | describe_result | invoke | outcome | cancel | query |
  query_result | question | answer | service | service_result | fatal`, as in §7.3. Typed errors are
  exactly `invalid_arguments | denied | unavailable | timeout | cancelled | host_service_failed |
  internal`.

### 4.2 Invocation record and approval (BC-050)

- [`invocation.v1.schema.json`](schemas/goose-dev/invocation.v1.schema.json):
  `openbox.invocation.v1`. Fields: `invocation_id`, `caller` (`goose_gateway | direct | flow |
  listener`), `binding_id`, `binding_generation`, `binding_rev`, `env_rev`, `policy_rev`, `tool`,
  `arguments_sha256`, `goose_call_id` (string or `"unknown"`), `policy` (`allow | needs_approval |
  deny`), `approval` (id, decision, decided_at, expires_at, bound arguments SHA-256), `dispatch`
  (intent_written_at, sent), `outcome` (`completed | failed | denied | cancelled | unknown`, once),
  `result_sha256`, `late` (bool), timestamps.
- `late` means: the call was dispatched to a worker and its caller had stopped waiting when the
  outcome arrived. A caller that stops waiting **before dispatch** (for example the MCP request
  from Goose disconnects or times out while the approval is pending) cancels the call: the
  approval is recorded `cancelled`, the outcome `cancelled`, nothing is dispatched, and a later
  answer to that approval is refused. A retry by that caller is a new invocation with a new
  approval, so it cannot produce a second effect from the old one.
- Credentials: the gateway token Goose receives in its extension declaration authorizes the MCP
  endpoint only. Approval answers, cancel, policy changes and record reads need the separate
  control credential, served on a separate listener, which no Goose-visible configuration contains.

### 4.3 Dev Host API (PuPu Main ↔ Host, BC-048/BC-051)

Routes exist only when the Host is started with `--dev-goose <dev-profile-root>`; without it they are
not mounted and answer 404 like any unknown route. Same Bearer token and exact-`Host` checks as the
existing `/v1/offline/*` routes.

| Route | Request schema | Reply schema |
| --- | --- | --- |
| `POST /v1/dev/goose/capabilities` | `{}` | [`dev-capabilities.v1`](schemas/goose-dev/dev-capabilities.v1.schema.json) |
| `POST /v1/dev/goose/start` | [`dev-start.v1`](schemas/goose-dev/dev-start.v1.schema.json) | [`dev-run.v1`](schemas/goose-dev/dev-run.v1.schema.json) |
| `POST /v1/dev/goose/poll` | `{profile_id, session_id, run_id}` | `dev-run.v1` |
| `POST /v1/dev/goose/respond` | [`dev-respond.v1`](schemas/goose-dev/dev-respond.v1.schema.json) | `dev-run.v1` |
| `POST /v1/dev/goose/cancel` | `{profile_id, session_id, run_id}` | `dev-run.v1` |

Key rules frozen with the schemas:

- `dev-capabilities.v1` reports `contract: "goose-dev-v1"`, the pinned Goose version and the binary
  digest the Host verified, the worker environment revisions, the supported matrix (`chat`,
  `builder_single_agent`), the refusal codes the Host can emit, and `real_provider: false` until #523
  and a D3 authorization exist. Main admits a dev run only from this live instance answer.
- `dev-start.v1` carries `profile_id` (must be the dev profile), `session_id`, `run_id`,
  `request_id`, and either `chat` text or a `builder` block (`resource_id`, `edit_token`,
  `definition_digest`, the saved v1 document, the engine binding record). The Host refuses with a
  typed reason before any dispatch; nothing is inherited from normal Memory, user skills, default
  workspace or provider settings (only fields in the request exist).
- `dev-run.v1` status is `starting | running | waiting | completed | failed | cancelled |
  refused | outcome_unknown`. `pending` is either null or one `tool_approval` bound to
  `(profile_id, session_id, run_id, attempt_id, interaction_id)`. `invocations` lists the
  `openbox.invocation.v1` summaries. `goose` reports pid/group/exit state and the session ID.
  `refusal` carries `{code, detail}`.
- `dev-respond.v1` must repeat the full binding tuple and the `arguments_sha256` the user saw. A
  foreign, stale, expired or already-decided interaction is refused and changes nothing.
- Poll and reconnect never dispatch. A run in `outcome_unknown` is never re-sent. Closing a view only
  stops polling; `cancel` is the only stop request. Dev switch off while a run is active: Main sends
  `cancel` and keeps showing the run until it reaches a terminal state or `outcome_unknown`; it never
  switches the run to another engine.

## 5. Consumer seam → contracts

Rows from the Builder CO note, mapped onto existing records. New SEQ/AC numbers are not needed in S0;
each row cites where the behaviour is specified and which slice tests it.

| Seam row | Contract | Specified in | Tested in |
| --- | --- | --- | --- |
| Dev entry → Main admission (explicit switch, dev profile, Main validates capabilities, renderer flag alone cannot dispatch) | BC-048 scope, BC-051 | §4.3; readiness rows 11, 12 | S4 (Main unit + packaged GUI), S5 |
| Builder save → run (saved definition, token/digest, frozen engine/Host/Goose/worker/policy binding; save B during A does not change A; unsupported graphs refused before dispatch) | BC-051, SEQ-047 | recipe-compatibility §4 | S3 (projection/preflight goldens from the real store), S4, S5 |
| Main ↔ Host (reuse bridge, versioned samples, normal validator not loosened) | BC-048, SEQ-044 | §4.3 | S2/S3 produce samples from the real Host; S4 validates them in Main |
| Interactions / lifecycle (answers bound to profile/session/run/attempt/interaction; close ≠ stop; pending/denied/cancelled/failed/unknown distinct; no replay; dev-disable while active) | BC-050, SEQ-044, SEQ-046, AC-069 | §4.3, arch §6.9–§6.10 | S1 (core), S2 (with Goose), S4/S5 (GUI) |
| Configuration / provenance (only declared dev workspace/tools/credential refs/budgets; consuming binaries and modules proven) | BC-048, BC-049, AC-067, AC-068 | arch §6.1–§6.2, §13 | S1 (worker module origins), S2 (Goose digest, env readback), S5 (packaged app) |

## 6. Slices

Each slice is one PR to the Host integration line (OpenBox) or to `dev` (PuPu), frozen at a head SHA
with green CI, reviewed by the project coordinator, then submitted to the OpenBox CO for independent
acceptance. Claude does not merge.

| Slice | Delivers | Tests and evidence label | Needs |
| --- | --- | --- | --- |
| S0 | This plan and the schemas | schema files parse; links resolve | — |
| S1 | Python and Rust workers, environment records, worker supervisor, invocation core, Goose gateway (MCP) without Goose | Actual worker processes (`actual-worker`): describe digests; approve/deny; cancel during approval and during execution; worker SIGKILL after `invoke` → `unknown`, not re-sent; stdin-EOF exit while blocked in a tool; close-on-exec pipe check; changed lock/binary refused; foreign/expired/reused approval refused; late result recorded `late`; import audit (no Unchain Agent/kernel classes loaded); actual interpreter, `sys.path`, module files and binary digests recorded. Gateway driven by a real MCP HTTP client in the test | Python 3.12 env built from a local `uv.lock`; no network |
| S2 | Goose adapter: process start, env allowlist, generated config, preflight readback, one-shot guard, cancel, process-group cleanup, next-start confirmation; loopback fixture provider | Checkpoint A with the actual Goose binary (`actual-goose`): §13 scenario, deny variant, every §13 item 5 negative, budget wire capture, Host SIGKILL cases of §6.10 | The Goose asset, after owner approval |
| S3 | Builder projection and preflight; dev routes | Golden projections from documents written by the real PuPu store code; each refusal code once; document byte-identical after the binding is written | S2 |
| S4 | PuPu dev switch, profile/namespace, Main admission and dev validator, engine binding record, dev Builder run view | Main unit tests against samples recorded from the S2/S3 Host; renderer tests; switch-off proves no Host dev call and no Goose process | S3; bridge decision |
| S5 | Checkpoint B on the packaged PuPu dev build | Actual consuming processes (packaged app digest, Main/Host versions, Goose path+digest, worker interpreter and module origins): enable → create/save/reopen/run → approve/deny → results → terminal state; disable and restart: no Goose start, normal chat/Default/Builder still work, existing data unchanged | S4 |
| S6 | D3 proposal (provider, model, account route, task, cost ceiling, artifacts) | none until authorized | owner authorization |

## 7. Open items

1. **Goose binary.** S2 onward needs the v1.61.1 macOS arm64 asset. Download is waiting for the
   owner's approval. Building from source at `66a0e6c` is heavier and also needs a test window.
2. **Bridge publication.** The existing PuPu ↔ Host bridge is unpublished WIP. S4 reuses it if it is
   published; otherwise S4 adds a minimal dev-only Main client and records the overlap.
3. **GitNexus.** The repo rule asks for GitNexus impact analysis before editing existing functions.
   The GitNexus service did not connect in this session. S1 adds new modules and only registers them
   in `main.rs`/`transport.rs`; each edit to an existing function lists its real callers by `grep`
   in the PR instead, and says so.
4. **Python environment.** The worker env is built offline from the local `uv` cache. If a package
   is missing from the cache, that is a download and is asked for first.

## 8. Findings from the actual Goose (S2, 2026-12-05)

Observed on the official v1.61.1 macOS arm64 binary (asset sha256 `1da551c5…d1d0dc`, binary
sha256 `87dce2da…281732`, tag → `66a0e6c`) behind the dev Host API; evidence in
[evidence/goose-522-s2](evidence/goose-522-s2/evidence.json).

1. **A non-gateway tool is always offered: `load_skill`, with two built-in skills.** Goose
   registers `SkillOperation` unconditionally (crates/goose/src/agents/state_machine_builder.rs#L135-L137
   at `66a0e6c`), so every model request lists `load_skill` next to the gateway tools, and the
   system prompt always lists the two skills compiled into the binary, `goose-doc-guide` and
   `web-search` (crates/goose/src/skills/builtins). Neither can be turned off by configuration at
   this commit. `load_skill` is not an extension, so `_goose/unstable/tools/list` and
   `tools_all_gateway` (readback) cannot see it; only the provider wire does. Besides the two
   built-ins it reads seven skill folders (three under the session working dir, four under the
   Goose home: `.agents/skills`, `config/skills`, `.claude/skills`, `.config/agents/skills`);
   `no_skills` requires all seven to be empty **before every prompt**, and the evidence asserts on
   the wire that the model is shown exactly the two built-ins. When the model calls `load_skill`,
   Goose asks for permission and the Host guard answers `reject_once` (observed). A built-in skill
   is text only; it cannot act without a tool, and the only tools are the gateway's. Accepted for
   the dev experiment by the project review; owner/Codex confirmation pending.
2. **Goose fetches `https://models.dev/api.json` on every start** (`model_catalog::initialize`,
   crates/goose-cli/src/main.rs#L25 and crates/goose/src/model_catalog.rs#L7). That is network
   egress outside the gateway and outside the provider. In offline mode the Host runs Goose under
   the same loopback-only `sandbox-exec` profile its other offline engines use, and the fetch fails
   (observed: no catalog written). A real-provider run (D3) needs an explicit egress decision for
   it (allow the catalog host, or keep it blocked and accept stale model limits); the project
   review recommends keeping it blocked. There is no configuration in this slice that reaches a
   real provider: the dev config has no `offline` switch, the network sandbox is mandatory, and the
   provider host must be exactly `http://127.0.0.1:<port>`.
3. **`_goose/unstable/config/read-all` is an effective view**: it includes environment overrides
   and the default entry of every bundled extension (for example `analyze`, `apps` with
   `enabled: true`) even though the session loads none of them. `config_matches_generated`
   therefore checks that the file on disk is byte-identical to the generated one and that the
   effective mode, provider, model and `developer.enabled` equal the binding; the loaded set is
   proven by the session readback (`extensions_equal_gateway`).
4. **Client extension selection beats config**: with `developer.enabled: true` injected into the
   config, `_meta.enabledExtensions` still loads only the gateway (observed), so the refusal comes
   from `config_matches_generated`, not `developer_absent`. Both levers are kept.
5. **Host hard crash (architecture §6.10, previously NOT_RUN)**: with the Host SIGKILLed while
   Goose was idle, waiting on the provider, or holding a gateway call waiting for approval, Goose
   exited on stdin EOF within the 15 s window in every case, and so did the workers; the next start
   confirmed all three processes gone and recorded the pending call `unknown`.
6. **Plugin discovery writes to the config file**: a plugin planted in the Goose home changed
   `config.yaml`, so both `config_matches_generated` and `no_plugins` refuse.
7. **Workspace and Goose home must not overlap.** A gateway tool writing into the Goose start dir
   or home could plant skills, plugins or config. The Host refuses to start when the dev workspace
   and the profile root overlap in either direction.

## 9. S3: Builder single-Agent runs (2026-12-05)

- **Producer path for the test documents.** The Builder Agent documents are produced by PuPu's own
  code at `dev` `ddfebe31`: its renderer modules build them (the graph edits, value helpers and
  Kernel factory the Builder panels call), the Kernel profile comes from PuPu's
  `kernel_profiles()`, and PuPu's `SkeletonResourceStore` saves them with its release-qa Unchain
  pair `4566816`. The fixture records the store's draft digest, diagnostics and its own preflight
  verdict per document (`apps/openbox-host/src/goose_dev/fixtures/pupu_builder_store.json`,
  regenerated by `apps/openbox-host/tests/pupu_builder/generate_fixture.py`). The Host's digest
  of each document equals the store's `draft_digest`. Clicking through the GUI is S5.
- **Semantics kept from Unchain's kernel runtime.** System prompt = the kernel prompt with
  `{{#input.NAME#}}` substituted; the task message = canonical JSON of all resolved inputs
  (Goose appends its own `<turn-context>` block after it).
- **No definition or user text in the recipe (S3 review).** Goose renders the whole recipe as a
  minijinja template, and the first projection's raw-block guard could be escaped
  (`A {{#}} {{ 7*7 }} {% raw %} B` became `49`). The recipe now carries only fixed text (title,
  description, instructions) and Host-checked values; the rendered kernel prompt is installed
  after `session/new` with `_goose/unstable/session/system-prompt/set` (append mode, not
  rendered) and the task goes in `session/prompt` (not rendered). Any value left in the recipe
  that contains template syntax (for example inside a `json_schema`) is refused with
  `template_syntax_unsupported`, a refusal code added to the dev-run and capabilities schemas.
- **Toolkit identity (S3 review).** A pool's tool matches only when its toolkit ID and tool name
  both equal a gateway tool's: the retained Python tools are Unchain CoreToolkit methods, which
  PuPu lists under toolkit `core`; OpenBox's Rust tool is PuPu's dev toolkit `openbox.dev` since
  S4 (S3 called it `openbox.rust`, which no PuPu toolkit named). A same-named tool of another toolkit (for example a user MCP
  server's `write`) is refused `tool_unavailable`, never served by OpenBox's.
- **Process-wide budgets.** `GOOSE_MAX_TOKENS`/`GOOSE_CONTEXT_LIMIT` are per Goose process, and one
  Goose process serves one binding generation. A Builder run whose saved budgets differ from the
  running process's is never run with the wrong budget. S3 refused it (`budget_not_preservable`),
  for chat after the S3 acceptance too. Since S4 the Host replaces the process instead: the dev
  profile admits one run at a time, so when a run needs other budgets the idle Goose process is
  stopped (exit observed; otherwise the run is refused `goose_unavailable` and no second process
  starts) and a new one is started in its own directory (`g<generation>-p<n>`). Goose sessions,
  and so chat history, do not carry over to the new process.
- **Start, Agent and End mappings (S3 acceptance).** The projection no longer skips Start and End.
  An Agent input that references a Start output is resolved through Start's output mapping to its
  run-input path. The End mapping is compiled and checked: the frozen run snapshot
  (`openbox.goose_dev.run.v1`) carries the output as exactly `{message}`, so this slice accepts only
  an End whose single output `message` comes from the Agent's final message. Any other saved
  mapping (a renamed End output, several outputs, a fixed value, an Agent output from another
  result field such as a `json_schema` property) is refused `unsupported_node` before dispatch,
  never answered as `{message}`. Returning other End shapes needs a revision of the run schema.
  Evidence uses documents that PuPu's own modules built and its store saved (fixture variants
  `end_renamed`, `end_two_outputs`, `end_agent_field`).
- **Per-run tool set.** A Builder run opens a new recipe session; the gateway serves only the tools
  its toolkit pools enable (enforced at the gateway, and advertised to Goose through the recipe
  extension's `available_tools`). The restriction stays until the next session is opened, since the
  Builder session itself stays open after its run.
- **Known gap:** the recipe, with its gateway token, stays in Goose's session database under the
  Goose home after stop; the token is revoked when the generation ends, so the stored copy grants
  nothing (architecture §6.5).
- **Not covered in S3:** Agents with a `json_schema` response (Goose adds its own final-output
  tool; the projection is unit-tested, the run is not), legacy built-ins (Explore/Default refuse
  `kernel_not_upgraded` until upgraded), and the engine binding record being written by PuPu (S4).
- **S2 gaps closed here:** `base_path` must be a relative path; the sandbox denies Goose any read
  of the seven skill folders and two plugin roots (mid-turn window closed); the workspace/profile
  overlap is checked before anything is created. Local services on `127.0.0.1` remain reachable
  from Goose; the no-real-provider guarantee assumes no local proxy to a real provider.

## 10. S4 Host changes (before the PuPu consumer)

- **Rust tool toolkit.** The gateway lists `env.rust.core` tools under toolkit `openbox.dev`, the
  ID of PuPu's dev toolkit; a Builder pool enabling `openbox.dev/file_sha256` reaches the Rust
  worker (fixture variant `rust_tool`, built and saved by PuPu's own code).
- **Budgets.** A run needing other process-wide budgets gets a new Goose process (see §9
  "Process-wide budgets"); chat then Builder and Builder then chat both run.
- **Tools probe.** `--goose-dev-tools-probe` and `Gateway::start_with_test_control` are compiled
  into debug builds and tests only; a release Host refuses the flag. PuPu starts the Host only with
  `--dev-goose`.
