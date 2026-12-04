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
| 3 | Gateway-only execution; native Goose routes off and read back | OpenBox | arch §6.1–§6.3, §9 | first path | **when Goose loads plugin hooks mid-session is unknown**; mitigated by write-deny on `.agents/`, `.config/goose/` and per-prompt re-check; must be tested, not assumed | BC-048, AC-067 | developer tool present; builtin present; plugin dir; recipe `retry`; `!echo x`; non-gateway permission request | #525, #520 |
| 4 | Approval authority in the OpenBox core; Host answers Goose prompts `allow_once`/`reject_once` only | OpenBox | arch §6.4, §10; Goose option mapping (UPS) | Agent tool calls | **pairing Goose's permission request to the gateway call** (arch §6.5) is an assumption; ambiguous pairs fail closed | BC-048, BC-050, AC-069 | foreign approval; expired approval; reuse across policy revision; ambiguous duplicate call; `*_always` never chosen | #514 |
| 5 | Python and Rust tools in separately pinned environments, one worker protocol | OpenBox | arch §7 | `core.read`, `core.write` (Python), `file_sha256` (Rust) | none for the checkpoint; `shell`/`lsp` need the process service | BC-049, AC-068 | changed lock/binary refused; worker killed after invoke → Unknown, not resent; no Unchain Agent/kernel construction in the worker | #519, #543 |
| 6 | Retained tools get host services; transitional `unchain` toolkit import allowed in the Python worker until #543, no kernel objects | OpenBox | arch §7.4, §8 | workspace, interaction | none | BC-049 | import audit | #543 |
| 7 | Cancel / disconnect / Unknown / late / crash rules | OpenBox | arch §6.6–§6.7, §10 | first path | Goose `session/load` reconciliation is #527, so v0.2.1 restart shows Unknown and does not resume tool effects | SEQ-044, SEQ-046 | cancel during approval; cancel during execution; Host SIGKILL; late result | #527 |
| 8 | Skeleton stays the source of truth; Agent nodes project to an ephemeral Goose recipe | PuPu (definition), OpenBox (projection) | ADR-0007 §1–§2, compat E1 | single Agent node | final-message boundary for `message` output must be observed | BC-051 | projection contains no `retry`, `sub_recipes`, non-gateway `extensions`, `parameters` | #535 |
| 9 | Deterministic structure runs in the OpenBox Flow executor | OpenBox | ADR-0007 §3, compat E3–E5 | none in v0.2.1 (refused) | none for v0.2.1 | BC-052 | — | #535 (v0.2.2) |
| 10 | `schema_version: 2` for Goose-bound Agent documents; v1 kept and editable | PuPu | ADR-0007 §4, compat §5 | create/save/reopen v2 single-Agent | none | BC-051 | unknown schema version refused; v1 document never rewritten | #535 |
| 11 | Basic Builder loop: create/save/reopen/run → approve/deny → Python/Rust results → completion | PuPu + OpenBox | compat §4, arch §13 | as listed | none in design; all runtime NOT_RUN | AC-067, AC-070 | each preflight refusal code in compat §4 | #522 |
| 12 | No silent legacy fallback; no engine change for active runs; no inherited approvals or credentials | OpenBox | ADR-0007 §6, arch §10 | all | none | BC-050 | Goose error does not start a legacy run; binding change invalidates open approvals | #553 |

## Decisions that belong to HAOXIANG (work proceeds on the recommendation)

| # | Question | Recommendation | Alternative | Affects |
| --- | --- | --- | --- | --- |
| D1 | Built-in Default on Goose in v0.2.1, given its Explore subagent pool | Default stays on its current route in v0.2.1; Goose offered for Agents without subagent pools; delegation arrives with #533 | Ship a Goose variant of Default without Explore | user-visible default agent |
| D2 | Goose mode in the first path | `approve` + Host auto-answers + user approval at the OpenBox core | `auto`, relying on extension readback alone | defense in depth |
| D3 | Real-model checkpoint (arch §13 step C) | One bounded run after offline steps pass | — | needs provider, model and budget named by you |
| D4 | Mid-run chat input on Goose in v0.2.1 | queue only; btw/fyi shown as unsupported | use Goose's unstable `steer` for fyi | chat behavior |
| D5 | Hooks pool | refuse on Goose until #535 proposes a governed design | drop the node type (a capability removal) | Builder |

## Readiness verdict proposed for review

No row carries an unresolved blocker that changes ownership or the permission model. Rows 3 and 4
carry assumptions that only #522 can test; they are written as required negative tests, and a failure
of either blocks the #522 acceptance, not the start of implementation. D1–D5 are product choices
with a recommended default. Codex records the independent verdict.
