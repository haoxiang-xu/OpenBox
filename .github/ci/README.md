# OpenBox CI

`workflows/ci.yml` runs on every pull request (any base branch) and on pushes to `main` and `claude/openbox-c1-host-baseline` (the Host integration branch), so a merged result gets its own evidence. Changing a PR's base does not start a run: push (e.g. rebase) after retargeting.

| Job | Runner | What it proves |
|---|---|---|
| `check` | ubuntu, windows | fmt (Linux), clippy `-D warnings`, workspace tests, lab smoke. `fail-fast` is off, so one OS failing never hides another. |
| `host-macos` | macos-26 arm64 | Skipped while a PR is a draft (macOS minutes bill at 10x on a private repo; a run takes ~25 min). For the PR **head commit** (not the merge commit): fmt, clippy, workspace tests, `cargo build -p openbox-host --release --locked`, then every `apps/openbox-host/tests/*_offline.py` against the pinned native engines. |

## Evidence bundle

`host-macos` uploads `openbox-host-evidence-<head sha>-run<run id>-<attempt>` (kept 30 days) containing:

- `MANIFEST.json` (`openbox.host-evidence.v1`): `status` is `passed`, `failed`, or `incomplete` (written first, so a cancelled or timed-out run never looks finished); commit, clean-tree flag, per-file SHA-256 of Host sources, release binary SHA-256, rustc/cargo, macOS version, SHA-256 of every pinned native file, and one result per step (PASS/FAIL/TIMEOUT/NOT_RUN, seconds, exit code, log path).
- `openbox-host`: the exact binary the offline tests ran.
- `logs/`: raw output per step.

The run's summary page shows the same table, plus processes a step left behind and cases a test itself reports as NOT_RUN.

Accept evidence only when all of these hold: the run concluded `success`; `MANIFEST.json` has `status: passed`; its `source.commit` equals the PR's final head and the run's `head_sha` in the API; `sha256(openbox-host)` equals `binary.sha256`. `host-macos` tests the PR head itself, while `check` tests the merge commit.

## Offline suite

- New `*_offline.py` files are picked up automatically. Each is invoked as `python3 -B <test> <openbox-host>`, with `OPENBOX_TEST_ASSETS` and `OPENBOX_TEST_NODE` set, a 15-minute timeout, and its own process group.
- Fewer than 10 discovered tests fails the run (broken discovery is not "nothing to test").
- Exclusions live in `EXCLUDED` in `run_host_evidence.py`, each with a reason (currently `engine_control_offline.py`, which needs a local VM).
- Pinned engines come from `host-assets.json`: archive SHA-256 is checked before extraction and every extracted file is checked against the same digests the Host verifies at spawn. Archives are cached by the spec's hash.
- No credentials are available; the tests use the loopback fixture model.

## Repeat runs (flake hunting)

Adding the `ci:stress` label to a PR starts one `host-macos` run with the Host unit tests and the cold-recovery/Stop offline tests (`OPENBOX_REPEAT_MATCH`) run 3 times and the rest once (~45 min). Only the run started by the label event repeats; later pushes are single-pass even if the label stays. Re-add the label to stress again. This surfaces intermittent failures; it does not prove the absence of races.

## Actions

Third-party actions are pinned to commit SHAs (tag in a comment).

## Toolchain

`rust-toolchain.toml` pins the compiler. CI and local runs use the same rustc and clippy, so a new stable release cannot break CI on its own. Bump it in a dedicated PR.
