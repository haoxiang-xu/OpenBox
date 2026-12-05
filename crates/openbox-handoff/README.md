# openbox-handoff (H08-B0)

Read-only, versioned projection of canonical chat history into a declared
target harness input. It produces a deterministic preview or a typed
rejection and never calls a model, executes a tool, creates a native session
or changes a binding. Contract: `docs/contracts.md` BC-046 / SEQ-042 / AC-066.
Ticket: haoxiang-xu/PuPu#510.

```bash
cargo run -p openbox-handoff --bin openbox-handoff-preview -- \
  crates/openbox-handoff/fixtures/unchain-9fa2496/chat-a.json \
  crates/openbox-handoff/fixtures/requests/chat-a.codex-acp.json
cargo run -p openbox-handoff --bin openbox-handoff-preview -- --matrix
```

| Path | Content |
| --- | --- |
| `fixtures/unchain-9fa2496/` | Fixed producer samples (`openbox.handoff.source.v1`); chat-c and chat-d are written through Unchain's SQLite store: results above and exactly at the 16,000-byte inline limit, and handle descriptors in text |
| `fixtures/generate_unchain_samples.py` | Regenerates them from a clean Unchain checkout at 9fa2496 |
| `fixtures/requests/`, `fixtures/expected/` | Preview requests and golden previews per target |
| `fixtures/capability-matrix.json` | Published capability matrix |

Regenerate samples (byte-identical output is expected):

```bash
git -C ../unchain worktree add --detach /tmp/unchain-9fa2496 9fa24966c26937cb47ff45838935c105408d8b08
python3 -I crates/openbox-handoff/fixtures/generate_unchain_samples.py /tmp/unchain-9fa2496 crates/openbox-handoff/fixtures/unchain-9fa2496
```

Error codes: `schema_version_unsupported`, `schema_invalid`, `producer_unsupported`,
`target_unsupported`, `budget_invalid`, `source_missing`, `range_invalid`,
`digest_mismatch`, `duplicate_event`, `watermark_mismatch`, `cross_scope`,
`binding_revision_mismatch`, `lifecycle_invalid`, `incomplete_tool_pair`, `run_in_progress`,
`unsupported_content`, `content_too_large`, `secret_handle_in_text`, `over_budget`.

Mutation check (every listed validation must be caught by the tests):

```bash
python3 crates/openbox-handoff/scripts/mutation_check.py
```
