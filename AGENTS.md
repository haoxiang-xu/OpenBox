# OpenBox project instructions

## Resource use and handoff

- Implementation is delegated to Claude. The coordinating chat handles requirements,
  handoff, independent acceptance and feedback. Implementation defects go back to
  Claude for a fix and then re-verification.
- Default to deterministic offline fixtures. Before model downloads, local model
  inference, real provider calls, builds, benchmarks, VMs or other high-load work,
  explain the resource/cost scope and obtain explicit approval for that run.
  Historical test authorization does not carry forward. Run approved heavy work
  serially within the agreed limits.
- qwen3:14b was removed at the user's request after the 2026-11-30 resource incident.
- Start a handoff with docs/handoff/README.md and docs/handoff/state.md.


- This is a long-term parallel project. Do not claim Python parity from a scripted
  fixture or translate every Python class mechanically. Keep explicit per-module status.
- Product scope: PuPu is a desktop UI for multiple harnesses. OpenBox packages and
  supervises Box environments; its native Rust harness is one implementation, not
  a required loop around external harnesses. Agent Builder serves Box delivery.
- Product intent: passive capabilities are Tools called by an Agent; active
  capabilities observe runtime phases or external events and react by policy.
  Use Callable/Observer as design vocabulary: Python's ActiveCapability and
  PassiveCapability aliases use the opposite viewpoint. SDK/protocol embedding
  is a separate integration concern. Ordinary Tool.invoke need not start an Agent;
  Agent.as_tool is the nested-Agent case. Preserve this distinction in examples.
- Start with docs/platform-architecture.md, docs/tui-integration.md,
  docs/core-inventory.md, docs/architecture.md, docs/roadmap.md and docs/contracts.md.
  Box environment/guarantee contracts are design scope; concrete OS isolation
  backend and Python bridge implementation remain deferred. A host process or venv
  must not be described as an OS sandbox. Require effective guarantees explicitly.
- The selected new TUI is OpenTUI in a separate Bun frontend with a Rust backend.
  Existing Ratatui M0 is a scripted lab, not evidence of OpenTUI integration.
- Prefer a small interface over exposing provider/UI/transport internals. TUI and
  tests call the same Rust interface; no terminal types in production core modules.
- Reuse upstream projects after a per-module evaluation in docs/reuse.md. A fork or
  source import needs an immutable origin, reason, retained notices and update plan.
- Before editing existing functions/classes/methods, run GitNexus upstream impact
  against this checkout. UNKNOWN is unresolved: inspect real callers/configuration.
  Warn before HIGH/CRITICAL changes. Before committing, index changes and inspect
  full detect_changes output, not only the truncated CLI display. The initial
  unborn repository diff may need an explicit empty-tree baseline.
- Build/test: cargo fmt --all --check; cargo clippy --workspace --all-targets --locked
  -- -D warnings; cargo test --workspace --locked. Behavior changes need meaningful
  regression tests. Use real adapters where practical and record fixture limits.
- No credential/network use is implicit in a test. Scripted lab tests stay offline.
- Record cross-process/provider/persistence contracts and recovery sequences as
  BC/SEQ/AC entries. Rust memory safety is not an OS sandbox. Never blindly retry
  an external effect after an unknown outcome.
- Preserve Python source and journals. New Rust persistence is not automatically
  compatible with existing SQLite/checkpoint/provider-wire formats.
- Keep changes scoped, use codex/ for work branches, and preserve reviewable evidence.
  Do not schedule autonomous ongoing work or release packages without user intent.
