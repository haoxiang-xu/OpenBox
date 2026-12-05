# ADR-0006: Build OpenBox's general agent path on Goose's native architecture

- Date: 2026-12-03 (America/Vancouver)
- Status: proposed for independent acceptance ([haoxiang-xu/PuPu#549](https://github.com/haoxiang-xu/PuPu/issues/549))
- Owner direction: HAOXIANG selected Goose on 2026-12-03 and asked for Goose's native architecture
  rather than reshaping OpenBox into Unchain's internal shape
  ([roadmap haoxiang-xu/PuPu#507](https://github.com/haoxiang-xu/PuPu/issues/507)).
- Details: [goose-architecture.md](../goose-architecture.md)
- Scope (owner direction, 2026-12-04): Goose runs only in PuPu dev mode behind an explicit switch,
  with its own profile and binding; current features keep their routes. A dev PASS is not a
  production cutover (#553).

## Context

OpenBox planned a native Rust harness (ADR-0002 to ADR-0004: shared execution core, rust-genai,
models.dev, rmcp) and already runs Codex ACP and Claude ACP through a generic Host with a per-chat
MCP broker (PR #5). The owner now wants Goose to be the general agent foundation and Unchain to be a
behavior reference and a source of retained Python tools only.

## Decision

1. Run Goose v1.61.1 (`66a0e6c`) as `goose acp`, a supervised child process, through the existing
   Host ACP adapter family. Consume the complete product backend; do not link the alpha `oi-kit-*`
   crates.
2. Goose owns reasoning, providers, the native session, context and compaction. OpenBox owns
   environments, processes, policy, credentials and invocation receipts. PuPu owns UI and Builder.
3. In the dev experiment every Goose tool is an OpenBox gateway tool. Goose's native execution
   routes are disabled and verified by preflight readback; a failed check refuses the run.
4. Approval authority sits in the OpenBox invocation core, shared by every entry path. The Host answers
   Goose's own permission prompts as a second guard and never chooses a persistent "always" option.
5. Python and Rust tools run in separately pinned environments behind one worker protocol. Retained
   tools get explicit host services; none may construct an Unchain Agent, KernelLoop,
   ToolExecutionHarness or RunState.

## Consequences

- ADR-0003 (rust-genai) and ADR-0004 (models.dev/rmcp) no longer apply to the Goose path. rmcp may
  still implement OpenBox's own gateway; models.dev is deferred (#524).
- The native loop work (OpenBox#2 P0–P9, PR #9 archive tool) is not extended. Accepted PR #3/#4/#5
  evidence keeps its original, bounded meaning.
- Several Goose surfaces we rely on are in its `unstable` ACP namespace. Every Goose upgrade is a new
  binding and re-runs the bypass inventory before admission.
- Until a Box backend is qualified (#520), the dev experiment claims no OS isolation.

## Rejected alternatives

- **Embed `oi-kit-agent` (alpha) as a library.** Gains in-process control but takes an alpha API as a
  stable dependency and rebuilds Goose's product wiring (permissions, sessions, providers) ourselves.
- **Keep building the native Rust loop and use Goose only for providers.** Two loops and two context
  owners, which is what the owner ruled out.
- **Wrap Goose inside an Unchain-style kernel.** Recreates the hidden-kernel problem; rejected by #507.
