#!/usr/bin/env python3
"""Independently check a downloaded evidence bundle against a source checkout.

Usage: verify_evidence.py <bundle-dir> <source-checkout> [<expected-commit>]
       (OPENBOX_EXPECTED_REPEAT: repetition count the producer was asked for)

Runs in a separate job on a different runner, after the bundle went through
artifact upload and download. Every check must hold; any missing or
mismatched evidence fails:

- the manifest says passed; the result rows are exactly the expected step
  names (mandatory cargo steps, every listed offline test, every declared
  repetition), each once; every row is PASS with exit code 0 and a non-empty
  raw log inside the bundle;
- it names the expected commit (when given) and the checkout is that commit;
- the binary in the bundle hashes to the recorded SHA-256;
- the recorded per-file source digests equal the checkout's files, and cover
  exactly the tracked files under the recorded prefixes;
- the offline results cover exactly .github/ci/host-offline-tests.txt;
- the declared platform is macOS on arm64 (the Host's only target).
"""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

MANDATORY = ('fmt', 'clippy', 'cargo-test', 'build-release')
# Must match SOURCE_PREFIXES in run_host_evidence.py.
SOURCE_PREFIXES = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
                   'apps/openbox-host/', 'apps/openbox-offline-fixture/', '.github/')


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def expected_steps(listed, repeat, repeat_match):
    """Step names run_host_evidence.py must have recorded, in any order."""
    names = list(MANDATORY)
    names += [f'cargo-test-host.repeat{i}' for i in range(2, repeat + 1)]
    pattern = re.compile(repeat_match or '.')
    for stem in sorted(listed):
        runs = repeat if pattern.search(stem) else 1
        names += [stem + (f'.repeat{i}' if runs > 1 else '') for i in range(1, runs + 1)]
    return names


def verify(bundle, src, expected=None, expected_repeat=None, out=print):
    """Return (ok, checks); out receives the human-readable report."""
    bundle, src = Path(bundle), Path(src).resolve()
    m = json.loads((bundle / 'MANIFEST.json').read_text())
    src_head = subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=src, capture_output=True,
                              text=True, check=True).stdout.strip()
    commit = m.get('source', {}).get('commit')
    binary = bundle / 'openbox-host'
    actual = sha256(binary) if binary.is_file() else None

    # Source digests: recompute every recorded file from the checkout, and
    # require the recorded set to be exactly the tracked files it should cover.
    tracked = subprocess.run(['git', 'ls-files'], cwd=src, capture_output=True, text=True,
                             check=True).stdout.splitlines()
    want = {p for p in tracked if p.startswith(SOURCE_PREFIXES) and (src / p).is_file()}
    recorded = m.get('source', {}).get('files_sha256') or {}
    mismatched = sorted(p for p, d in recorded.items() if not (src / p).is_file() or sha256(src / p) != d)
    missing = sorted(want - set(recorded))
    extra = sorted(set(recorded) - want)

    results = m.get('results') or []
    listed = {l.strip()[:-3] for l in (src / '.github/ci/host-offline-tests.txt').read_text().splitlines()
              if l.strip() and not l.lstrip().startswith('#')}
    ci = m.get('ci') or {}
    try:
        repeat = int(ci.get('repeat', 1))
    except (TypeError, ValueError):
        repeat = 0
    want_steps = expected_steps(listed, max(repeat, 1), ci.get('repeat_match'))
    got_steps = [r.get('name') for r in results]
    dupes = sorted({n for n in got_steps if got_steps.count(n) > 1})
    unexpected = sorted(set(got_steps) - set(want_steps))
    absent = sorted(set(want_steps) - set(got_steps))
    bad_rows = []
    for r in results:
        log = bundle / str(r.get('log') or '')
        if r.get('status') != 'PASS':
            bad_rows.append(f'{r.get("name")}: status {r.get("status")}')
        elif r.get('exit') != 0:
            bad_rows.append(f'{r.get("name")}: PASS with exit {r.get("exit")}')
        elif not r.get('log') or not str(r['log']).startswith('logs/') or '..' in Path(r['log']).parts:
            bad_rows.append(f'{r.get("name")}: bad log path {r.get("log")!r}')
        elif not log.is_file() or log.stat().st_size == 0:
            bad_rows.append(f'{r.get("name")}: log missing or empty')
    plat = m.get('platform', {})

    out(f'manifest status : {m.get("status")}')
    out(f'manifest commit : {commit}')
    out(f'expected commit : {expected or "(not checked)"}')
    out(f'checkout commit : {src_head}')
    out(f'manifest sha256 : {m.get("binary", {}).get("sha256")}')
    out(f'sha256(openbox-host): {actual}')
    out(f'platform        : macOS {plat.get("os")} {plat.get("arch")}; {m.get("binary", {}).get("rustc")}')
    out(f'source files    : {len(recorded)} recorded, {len(want)} expected; '
          f'mismatched {mismatched[:5]}, missing {missing[:5]}, extra {extra[:5]}')
    out(f'steps           : {len(results)} recorded, {len(want_steps)} expected (repeat {repeat}); '
        f'absent {absent[:8]}, unexpected {unexpected[:8]}, duplicated {dupes[:8]}')
    out(f'row problems    : {bad_rows[:8]}')
    checks = {
        'status is passed': m.get('status') == 'passed',
        'repeat count is valid and as requested': repeat >= 1 and (expected_repeat is None or repeat == expected_repeat),
        'steps are exactly the expected set': not (absent or unexpected or dupes),
        'every row PASS, exit 0, raw log present': bool(results) and not bad_rows,
        'commit matches expected': expected is None or commit == expected,
        'checkout is the manifest commit': commit == src_head,
        'binary present': actual is not None,
        'binary sha256 matches manifest': actual is not None and actual == m.get('binary', {}).get('sha256'),
        'source digests match checkout': bool(recorded) and not (mismatched or missing or extra),
        'offline test list is non-empty': bool(listed),
        'platform is macOS arm64': plat.get('arch') == 'arm64' and bool(re.match(r'\d+(\.\d+)*$', str(plat.get('os')))),
    }
    for name, ok in checks.items():
        out(f'{"ok  " if ok else "FAIL"} {name}')
    return all(checks.values()), checks


def main():
    if len(sys.argv) not in (3, 4):
        raise SystemExit(__doc__)
    expected = sys.argv[3] if len(sys.argv) == 4 and sys.argv[3] else None
    # The repetition count the workflow asked the producer for, if known.
    want_repeat = os.environ.get('OPENBOX_EXPECTED_REPEAT')
    ok, _ = verify(sys.argv[1], sys.argv[2], expected, int(want_repeat) if want_repeat else None)
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
