# OpenBox CI

`workflows/ci.yml` runs on every pull request (any base branch) and on pushes to `main` and `claude/openbox-c1-host-baseline` (the Host integration branch), so a merged result gets its own evidence. Changing a PR's base does not start a run: push (e.g. rebase) after retargeting.

| Job | Runner | What it proves |
|---|---|---|
| `check` | ubuntu, windows | fmt (Linux), clippy `-D warnings`, workspace tests, lab smoke. `fail-fast` is off, so one OS failing never hides another. |
| `host-macos` | macos-26 arm64 | Runs on drafts too (~22 min; free on a public repo). For the PR **head commit** (not the merge commit): fmt, clippy, workspace tests, `cargo build -p openbox-host --release --locked`, then every `apps/openbox-host/tests/*_offline.py` against the pinned native engines. |

## Evidence bundle

`host-macos` uploads `openbox-host-evidence-<head sha>-run<run id>-<attempt>` (kept 30 days) containing:

- `MANIFEST.json` (`openbox.host-evidence.v1`): `status` is `passed`, `failed`, or `incomplete` (written first, so a cancelled or timed-out run never looks finished); commit, clean-tree flag, per-file SHA-256 of Host sources, release binary SHA-256, rustc/cargo, macOS version, SHA-256 of every pinned native file, and one result per step (PASS/FAIL/TIMEOUT/NOT_RUN, seconds, exit code, log path).
- `openbox-host`: the exact binary the offline tests ran.
- `logs/`: raw output per step.

The run's summary page shows the same table, plus processes a step left behind and cases a test itself reports as NOT_RUN. Leftover processes are shown but do not fail the run (the offline tests assert their own cleanup).

The `verify-evidence` job downloads the uploaded bundle on a separate Linux runner and checks, against a fresh checkout of the commit `host-macos` actually built. The commit, the repetition count and which offline tests repeat are passed from `host-macos` as job outputs, so nothing the verifier expects comes from the bundle it checks. It requires: `status: passed`; the result rows are exactly the expected names (the 4 mandatory cargo steps, every listed offline test, every requested repetition), each once; every row is PASS with integer exit 0, its own non-empty raw log at `logs/<step>.log`, and no leftover processes; schema v1, a clean producer tree, and the rustc pinned in `rust-toolchain.toml`; the manifest's repeat count and scope equal what was requested; the commit; `sha256(openbox-host)`; every recorded source digest and that they cover exactly the tracked Host/CI files; that the offline results cover exactly `host-offline-tests.txt`; and that the platform is macOS arm64. Any mismatch fails. Negative tests for the verifier (`test_verify_evidence.py`) run in the Linux `check` job; its log is the reviewer-readable proof. It also runs for cancelled runs and then fails, showing `incomplete`.

Accept evidence only when all of these hold: the run concluded `success`; `MANIFEST.json` has `status: passed`; its `source.commit` equals the PR's final head and the run's `head_sha` in the API; `sha256(openbox-host)` equals `binary.sha256`. `host-macos` tests the PR head itself, while `check` tests the merge commit.

## Offline suite

- New `*_offline.py` files are picked up automatically. Each is invoked as `python3 -B <test> <openbox-host>`, with `OPENBOX_TEST_ASSETS` and `OPENBOX_TEST_NODE` set, a 15-minute timeout, and its own process group.
- `host-offline-tests.txt` is the exact list CI must run. A discovered `*_offline.py` that is not listed, or a listed one that is missing, fails the run. Add new tests to the list in the same PR.
- A test that skips a case on purpose must print `NOT_RUN` (that literal string) so the summary and `not_run_inside_tests` show it.
- Exclusions live in `EXCLUDED` in `run_host_evidence.py`, each with a reason (currently `engine_control_offline.py`, which needs a local VM).
- Pinned engines come from `host-assets.json`: archive SHA-256 is checked before extraction and every extracted file is checked against the same digests the Host verifies at spawn. Archives are cached by the spec's hash.
- No credentials are available; the tests use the loopback fixture model.

## Repeat runs (flake hunting)

Adding the `ci:stress` label to a PR starts one `host-macos` run with the Host unit tests and the cold-recovery/Stop offline tests (`OPENBOX_REPEAT_MATCH`) run 3 times and the rest once (~45 min). Only the run started by the label event repeats; later pushes are single-pass even if the label stays. Re-add the label to stress again. This is a smoke check: a test that fails 5% of the time is caught only ~14% of the time by 3 repeats.

A nightly run (09:17 UTC, plus manual `workflow_dispatch` with `ref` and `repeat` inputs) repeats the same subset 8x on `claude/openbox-c1-host-baseline` (~80 min, 180 min timeout), which catches a 5% flake with ~34% probability per night and ~95% within a week. **GitHub only runs `schedule`/`workflow_dispatch` from the default branch's copy of the workflow, so this is inactive until this `ci.yml` is on `main`.** Nightly artifacts are named `openbox-host-evidence-nightly-run<id>-<attempt>`; the manifest records the commit that was checked out.

## Actions

Third-party actions are pinned to commit SHAs (tag in a comment).

## Toolchain

`rust-toolchain.toml` pins the compiler. CI and local runs use the same rustc and clippy, so a new stable release cannot break CI on its own. Bump it in a dedicated PR.
