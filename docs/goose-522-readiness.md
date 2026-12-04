# #522 start gate: joint #549 / #550 decision and readiness table

Tickets: [haoxiang-xu/PuPu#549](https://github.com/haoxiang-xu/PuPu/issues/549) (architecture),
[haoxiang-xu/PuPu#550](https://github.com/haoxiang-xu/PuPu/issues/550) (Recipe), gate for
[haoxiang-xu/PuPu#522](https://github.com/haoxiang-xu/PuPu/issues/522). Sources:
[goose-architecture.md](goose-architecture.md), [ADR-0006](decisions/0006-goose-native-foundation.md),
[ADR-0007](decisions/0007-recipe-execution-on-goose.md), [recipe-compatibility.md](recipe-compatibility.md).

Rule from the tickets: a blocker that affects permissions, execution ownership, recovery or the basic
Builder task loop prevents readiness PASS. Documentation PASS is design readiness only; every row's
runtime evidence is NOT_RUN until #522 produces it.

## Decisions

| # | Decision | Owner | Fixed evidence (SRC unless noted) | Supported scope (v0.2.1) | Unresolved blocker | Contracts | Negative cases | Follow-up |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Goose runs as `goose acp` v1.61.1 under the Host; no `oi-kit-*` linking | OpenBox | arch §1–§2, ADR-0006 | macOS arm64 | none | BC-048 | wrong Goose digest refused | #518 for install/rollback |
| 2 | One owner per fact; no second loop; no Goose message copies in OpenBox | Goose / OpenBox / PuPu | arch §4 | all v0.2.1 paths | none | BC-050 | — | #526, #539 |
| 3 | Gateway-only execution: generated config disables the default `developer` builtin (recipe extensions are additive on the ACP path), environment allowlist, named provider allowlist (`openai`, `anthropic`), `/`/`!` prompt refusal, session cwd outside workspace roots, Goose started in an empty Host-owned dir, named readback checks | OpenBox | arch §6.1–§6.5, §9.1–§9.2; upstream tests for builtin selection (UPS) | first path | none open in design: hooks load once per process from the Goose cwd (SRC, agents/services.rs#L566-L567), so checking the empty start dir and Goose home covers them | BC-048, AC-067 | `developer` left enabled; bundled builtin; `slash_commands` in config and user prompts `/grind`, `/clear`, a recipe command (N1); skill in the start dir; plugin in start dir or Goose home; system config present; inherited `GOOSE_MODE=auto`; non-allowlisted provider (`claude_code`, `azure` whose auth runs `az`); stored `AlwaysAllow`; recipe `retry`; `!echo x`; Goose child process seen by the supervisor scan (detection only, blind to short-lived and `setsid` children) | #525, #520 |
| 4 | Approval authority in the OpenBox core at the gateway; Host answers Goose prompts `allow_once`/`reject_once` only, as a guard | OpenBox | arch §6.7–§6.8, §10; Goose option mapping (UPS); `AlwaysAllow` bypass (SRC, permission_inspector.rs#L161-L170) | Agent tool calls | none: pairing Goose's call ID to the gateway call is evidence only; if it fails, the invocation runs under its OpenBox ID with `goose_call_id: unknown` | BC-048, BC-050, AC-069 | foreign approval; expired approval; reuse across policy revision; ambiguous duplicate call still governed by its own invocation; `*_always` never chosen; `permission_store_empty` | #514 |
| 5 | Python and Rust tools in separately pinned environments, one worker protocol | OpenBox | arch §7 | `core.read`, `core.write` (Python), `file_sha256` (Rust) | none for the checkpoint; `shell`/`lsp` need the process service | BC-049, AC-068 | changed lock/binary refused; worker killed after invoke → Unknown, not resent; no Unchain Agent/kernel construction in the worker | #519, #543 |
| 6 | Retained tools get host services; transitional `unchain` toolkit import allowed in the Python worker until #543, no kernel objects | OpenBox | arch §7.4, §8 | workspace, interaction | none | BC-049 | import audit | #543 |
| 7 | Cancel / disconnect / Unknown / late / crash rules | OpenBox | arch §6.9–§6.10, §10 | first path | Goose `session/load` reconciliation is #527, so v0.2.1 restart shows Unknown and does not resume tool effects | SEQ-044, SEQ-046 | cancel during approval; cancel during execution; Host SIGKILL; late result | #527 |
| 8 | Skeleton stays the source of truth; Agent nodes project to an ephemeral Goose recipe | PuPu (definition), OpenBox (projection) | ADR-0007 §1–§2, compat E1 | single Agent node | final-message boundary for `message` output must be observed | BC-051 | projection contains no `retry`, `sub_recipes`, non-gateway `extensions`, `parameters` | #535 |
| 9 | Deterministic structure runs in the OpenBox Flow executor | OpenBox | ADR-0007 §3, compat E3–E5 | none in v0.2.1 (refused) | none for v0.2.1 | BC-052 | — | #535 (v0.2.2) |
| 10 | v0.2.1 keeps `schema_version: 1` plus a PuPu-store engine binding record; `schema_version: 2` (scoped redesign of the Agent node) is #535 with a validator owner outside Unchain | PuPu (store record, #522); OpenBox (preflight); #535 (v2) | ADR-0007 §4, compat §4–§5; store validates via `unchain.skeleton` (SRC) | create/save/reopen v1 single-Agent with Goose binding | none for v0.2.1; v2 validator owner must be named by #535 | BC-051 | stale or missing engine binding refused; document byte-identical after binding written | #522, #535 |
| 11 | Basic Builder loop: create/save/reopen/run → approve/deny → Python/Rust results → completion | PuPu + OpenBox | compat §4, arch §13 | as listed | none in design; all runtime NOT_RUN. The provider credential path (proposed #523 scope change, needs Codex's agreement) is required for step C and any real run, not for offline steps A/B; built-ins need the legacy upgrade first (`kernel_not_upgraded`) | AC-067, AC-070 | each preflight refusal code in compat §4 | #522 |
| 12 | No silent legacy fallback; no engine change for active runs; no inherited approvals or credentials | OpenBox | ADR-0007 §6, arch §10 | all | none | BC-050 | Goose error does not start a legacy run; binding change invalidates open approvals | #553 |

## Decisions that belong to HAOXIANG (work proceeds on the recommendation)

| # | Question | Recommendation | Alternative | Affects |
| --- | --- | --- | --- | --- |
| D1 | Built-in Default on Goose in v0.2.1, given its Explore subagent pool | Two views: Claude: Default stays on its current route; Goose offered for Agents without subagent pools. Internal reviewer: add an opt-in "Default (Goose)" without Explore so v0.2.1 has a usable Goose chat; legacy Default stays the default | — | user-visible default agent; either way Default-on-legacy is a #553 cutover blocker until #533 |
| D2 | Goose mode in the first path | `approve` + Host auto-answers + user approval at the OpenBox core | `auto`, relying on extension readback alone | defense in depth |
| D3 | Real-model checkpoint (arch §13 step C) | One bounded run after offline steps pass | — | needs provider, model and budget named by you |
| D4 | Mid-run chat input on Goose in v0.2.1 | queue only; btw/fyi shown as unsupported | use Goose's unstable `steer` for fyi | chat behavior |
| D5 | Hooks pool | refuse on Goose until #535 proposes a governed design | drop the node type (a capability removal) | Builder; #553 cutover blocker until decided |

## Readiness verdict proposed for review

No row carries an unresolved blocker that changes ownership or the permission model. Row 3 is
answered from source (builtin selection, config lever, hook load timing, provider and environment
routes) and row 4 no longer depends on pairing. What remains are runtime confirmations on the exact
Goose artifact, written as required negative tests; a failure blocks #522 acceptance, not the start of
implementation. #553 cutover blockers (Default on legacy, delegation, hooks pool, memory, Flow
executor cases) are listed in recipe-compatibility.md §3. D1–D5 are product choices
with a recommended default. Codex records the independent verdict.
