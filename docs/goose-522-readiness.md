# #522 start gate: joint #549 / #550 decision and readiness table

Tickets: [haoxiang-xu/PuPu#549](https://github.com/haoxiang-xu/PuPu/issues/549) (architecture),
[haoxiang-xu/PuPu#550](https://github.com/haoxiang-xu/PuPu/issues/550) (Recipe), gate for
[haoxiang-xu/PuPu#522](https://github.com/haoxiang-xu/PuPu/issues/522). Sources:
[goose-architecture.md](goose-architecture.md), [ADR-0006](decisions/0006-goose-native-foundation.md),
[ADR-0007](decisions/0007-recipe-execution-on-goose.md), [recipe-compatibility.md](recipe-compatibility.md).

Rule from the tickets: a blocker that affects permissions, execution ownership, recovery or the basic
Builder task loop prevents readiness PASS. Documentation PASS is design readiness only; every row's
runtime evidence is NOT_RUN until #522 produces it.

## Scope

**Scope (owner direction, 2026-12-04; [#555](https://github.com/haoxiang-xu/PuPu/issues/555#issuecomment-7420169832)).**
Goose runs only in PuPu **dev mode**, behind an explicit switch, with its own dev profile and binding.
Every Builder definition, Recipe, Workflow, Explore, Default, hooks pool and chat feature keeps its
current route for normal use and is not reduced. "Refused" below always means refused **for the dev
Goose experiment**; the same definition still runs normally on its current route. "Supported on
Goose" describes the dev experiment, not a production switch (#553).

## Decisions

| # | Decision | Owner | Fixed evidence (SRC unless noted) | Supported scope (v0.2.1 dev experiment) | Unresolved blocker | Contracts | Negative cases | Follow-up |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Goose runs as `goose acp` v1.61.1 under the Host; no `oi-kit-*` linking | OpenBox | arch §1–§2, ADR-0006 | macOS arm64 | none | BC-048 | wrong Goose digest refused | #518 for install/rollback |
| 2 | One owner per fact; no second loop; no Goose message copies in OpenBox | Goose / OpenBox / PuPu | arch §4 | all v0.2.1 paths | none | BC-050 | — | #526, #539 |
| 3 | Gateway-only execution: generated config disables the default `developer` builtin (recipe extensions are additive on the ACP path), environment allowlist, named provider allowlist (`openai`, `anthropic`), `/`/`!` prompt refusal, session cwd outside workspace roots, Goose started in an empty Host-owned dir, named readback checks | OpenBox | arch §6.1–§6.5, §9.1–§9.2; upstream tests for builtin selection (UPS) | first path | none open in design: hooks load once per process from the Goose cwd (SRC, agents/services.rs#L566-L567), so checking the empty start dir and Goose home covers them | BC-048, AC-067 | `developer` left enabled; bundled builtin; `slash_commands` in config and user prompts `/grind`, `/clear`, a recipe command (N1); skill in the start dir; plugin in start dir or Goose home; system config present; inherited `GOOSE_MODE=auto`; non-allowlisted provider (`claude_code`, `azure` whose auth runs `az`); stored `AlwaysAllow`; recipe `retry`; `!echo x`; Goose child process seen by the supervisor scan (detection only, blind to short-lived and `setsid` children) | #525, #520 |
| 4 | Approval authority in the OpenBox core at the gateway; Host answers Goose prompts `allow_once`/`reject_once` only, as a guard | OpenBox | arch §6.7–§6.8, §10; Goose option mapping (UPS); `AlwaysAllow` bypass (SRC, permission_inspector.rs#L161-L170) | Agent tool calls | none: pairing Goose's call ID to the gateway call is evidence only; if it fails, the invocation runs under its OpenBox ID with `goose_call_id: unknown` | BC-048, BC-050, AC-069 | foreign approval; expired approval; reuse across policy revision; ambiguous duplicate call still governed by its own invocation; `*_always` never chosen; `permission_store_empty` | #514 |
| 5 | Python and Rust tools in separately pinned environments, one worker protocol | OpenBox | arch §7 | `core.read`, `core.write` (Python), `file_sha256` (Rust) | none for the checkpoint; `shell`/`lsp` need the process service | BC-049, AC-068 | changed lock/binary refused; worker killed after invoke → Unknown, not resent; no Unchain Agent/kernel construction in the worker | #519, #543 |
| 6 | Retained tools get host services; transitional `unchain` toolkit import allowed in the Python worker until #543, no kernel objects | OpenBox | arch §7.4, §8 | workspace, interaction | none | BC-049 | import audit | #543 |
| 7 | Cancel / disconnect / Unknown / late / crash rules | OpenBox | arch §6.9–§6.10, §10 | first path | the first #522 checkpoint only proves restart leaves calls `unknown` without replay; #527 still owes the v0.2.1 outcome (Goose session restore plus invocation reconciliation). Host hard crash relies on child stdin EOF and next-start confirmation, recorded `unknown` when unconfirmed (arch §6.10) | SEQ-044, SEQ-046 | cancel during approval; cancel during execution; Host SIGKILL; late result | #527 |
| 8 | Skeleton stays the source of truth; Agent nodes project to an ephemeral Goose recipe | PuPu (definition), OpenBox (projection) | ADR-0007 §1–§2, compat E1 | single Agent node | final-message boundary for `message` output must be observed | BC-051 | projection contains no `retry`, `sub_recipes`, non-gateway `extensions`, `parameters` | #535 |
| 9 | Deterministic structure runs in the OpenBox Flow executor | OpenBox | ADR-0007 §3, compat E3–E5 | none in v0.2.1 (refused) | none for v0.2.1 | BC-052 | — | #535 (v0.2.2) |
| 10 | v0.2.1 keeps `schema_version: 1` plus a PuPu-store engine binding record; `schema_version: 2` (scoped redesign of the Agent node) is #535 with a validator owner outside Unchain | PuPu (store record, #522); OpenBox (preflight); #535 (v2) | ADR-0007 §4, compat §4–§5; store validates via `unchain.skeleton` (SRC) | create/save/reopen v1 single-Agent with Goose binding | none for v0.2.1; v2 validator owner must be named by #535 | BC-051 | stale or missing engine binding refused; document byte-identical after binding written | #522, #535 |
| 11 | Dev-mode basic Builder loop: create/save/reopen/run → approve/deny → Python/Rust results → completion | PuPu + OpenBox | compat §4, arch §13 | as listed | none in design; all runtime NOT_RUN. The provider credential path (#523) is required for step C and any real run, not for offline steps A/B; built-ins need the legacy upgrade first (`kernel_not_upgraded`) | AC-067, AC-070 | each preflight refusal code in compat §4 | #522 |
| 12 | No silent legacy fallback; no engine change for active runs; no inherited approvals or credentials | OpenBox | ADR-0007 §6, arch §10 | all | none | BC-050 | Goose error does not start a legacy run; binding change invalidates open approvals | #553 |
| 13 | Token budgets of the saved Agent are preserved (`output_tokens` → `GOOSE_MAX_TOKENS`, `context_window` → `GOOSE_CONTEXT_LIMIT`) or the run is refused | OpenBox (projection), #522 (wire capture) | compat §4; Unchain kernel_config.py; Goose model_config.rs (SRC) | single Agent node | none in design: source shows the configured output cap wins over canonical limits and `GOOSE_CONTEXT_LIMIT` is the override; runtime confirmation by the step-A wire capture, `budget_unverifiable` until it passes | BC-051, AC-070 | captured request cap ≠ `output_tokens`; saved value above what the model allows (`budget_not_preservable`) | #522 |
| 14 | Provider-credential delivery (OpenBox credential path → Goose process environment) | #523 (recorded by the schedule PM) | arch §6.2, §12; [#523 comment](https://github.com/haoxiang-xu/PuPu/issues/523#issuecomment-7417955153) | needed for step C and any real run | none for ownership; security limits recorded in arch §6.2 | BC-048 | old gateway token and approvals invalid after restart; local cleanup does not revoke the provider key | #523 |

## Dev implementation configuration

The earlier D1–D5 were written as production choices for v0.2.1. The owner answered them by choosing
dev-only validation, so they are **withdrawn as production choices** and are not asked again. Within
that approved dev scope, #522 implements and tests this conservative configuration. It applies only
to the dev experiment; normal features and their routes do not change.

| # | Dev-experiment setting | Configuration for #522 | Normal use |
| --- | --- | --- | --- |
| D1 | Agent used by the dev chat | A plain experimental single-Agent Builder definition; no new Default is added | Original Default unchanged |
| D2 | Goose mode | `approve`, Host one-shot guard (`allow_once` only for gateway tools), real user approval at the OpenBox core | Unchanged |
| D3 | Real-model run | Provider, model and budget decided in a later authorized window, after offline steps A and B pass | — |
| D4 | Mid-run messages in a dev Goose chat | Queue only | Chat FYI/BTW unchanged |
| D5 | Hooks pool in the dev experiment | Refused for the experiment | Builder hooks unchanged |

## Readiness verdict proposed for review

Design items answered from source: rows 3, 4 and 13; row 14 has its owner (#523). The dev
implementation configuration above is fixed within the approved dev scope; only D3 waits for a later
authorized window. **Implementation-start readiness is separate from runtime acceptance:** the
runtime confirmations each row lists (EOF exit after a Host crash, budget wire capture, readback on
the packaged binary) are tests #522 must implement and pass; their NOT_RUN state does not block
starting #522. #527's v0.2.1 recovery outcome for the dev consumer is not reduced by the first
checkpoint (row 7). Nothing here changes a current feature; items a future production cutover would
need are listed in recipe-compatibility.md §3 for #553. Codex records the independent verdict.
