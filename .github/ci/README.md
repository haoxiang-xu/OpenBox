# OpenBox CI

`workflows/ci.yml` runs on every pull request (any base branch) and on pushes to `main`.

| Job | Runner | What it proves |
|---|---|---|
| `check` | ubuntu, windows | fmt (Linux), clippy `-D warnings`, workspace tests, lab smoke. `fail-fast` is off, so one OS failing never hides another. |
| `host-macos` | macos-26 arm64 | Skipped while a PR is a draft (macOS minutes bill at 10x on a private repo; a run takes ~25 min). For the PR **head commit** (not the merge commit): fmt, clippy, workspace tests, `cargo build -p openbox-host --release --locked`, then every `apps/openbox-host/tests/*_offline.py` against the pinned native engines. |

## Evidence bundle

`host-macos` uploads `openbox-host-evidence-<head sha>` (kept 30 days) containing:

- `MANIFEST.json` (`openbox.host-evidence.v1`): commit, clean-tree flag, per-file SHA-256 of Host sources, release binary SHA-256, rustc/cargo, macOS version, SHA-256 of every pinned native file, and one result per step (PASS/FAIL/TIMEOUT/NOT_RUN, seconds, exit code, log path).
- `openbox-host`: the exact binary the offline tests ran.
- `logs/`: raw output per step.

The run's summary page shows the same table. Reviewers should accept evidence only when the manifest's `commit` equals the PR's final head.

## Offline suite

- New `*_offline.py` files are picked up automatically. Each is invoked as `python3 -B <test> <openbox-host>`, with `OPENBOX_TEST_ASSETS` and `OPENBOX_TEST_NODE` set, a 15-minute timeout, and its own process group.
- Exclusions live in `EXCLUDED` in `run_host_evidence.py`, each with a reason (currently `engine_control_offline.py`, which needs a local VM).
- Pinned engines come from `host-assets.json`: archive SHA-256 is checked before extraction and every extracted file is checked against the same digests the Host verifies at spawn. Archives are cached by the spec's hash.
- No credentials are available; the tests use the loopback fixture model.

## Repeat runs (flake hunting)

Add the `ci:stress` label to a PR to rerun `host-macos` with every offline test and the Host unit tests run 5 times. This surfaces intermittent failures; it does not prove the absence of races.

## Toolchain

`rust-toolchain.toml` pins the compiler. CI and local runs use the same rustc and clippy, so a new stable release cannot break CI on its own. Bump it in a dedicated PR.
