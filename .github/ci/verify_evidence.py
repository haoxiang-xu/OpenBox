#!/usr/bin/env python3
"""Independently check a downloaded evidence bundle against a source checkout.

Usage: verify_evidence.py <bundle-dir> <source-checkout> [<expected-commit>]

Runs in a separate job on a different runner, after the bundle went through
artifact upload and download. Every check must hold; any missing or
mismatched evidence fails:

- the manifest says passed, and every recorded step is PASS;
- it names the expected commit (when given) and the checkout is that commit;
- the binary in the bundle hashes to the recorded SHA-256;
- the recorded per-file source digests equal the checkout's files, and cover
  exactly the tracked files under the recorded prefixes;
- the offline results cover exactly .github/ci/host-offline-tests.txt;
- the declared platform is macOS on arm64 (the Host's only target).
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

# Must match SOURCE_PREFIXES in run_host_evidence.py.
SOURCE_PREFIXES = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
                   'apps/openbox-host/', 'apps/openbox-offline-fixture/', '.github/')


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def main():
    if len(sys.argv) not in (3, 4):
        raise SystemExit(__doc__)
    bundle, src = Path(sys.argv[1]), Path(sys.argv[2]).resolve()
    expected = sys.argv[3] if len(sys.argv) == 4 and sys.argv[3] else None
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
    not_pass = [f'{r["name"]}={r["status"]}' for r in results if r.get('status') != 'PASS']
    listed = {l.strip()[:-3] for l in (src / '.github/ci/host-offline-tests.txt').read_text().splitlines()
              if l.strip() and not l.lstrip().startswith('#')}
    ran = {re.sub(r'\.repeat\d+$', '', r['name']) for r in results if r['name'].endswith('_offline')
           or re.search(r'_offline\.repeat\d+$', r['name'])}
    plat = m.get('platform', {})

    print(f'manifest status : {m.get("status")}')
    print(f'manifest commit : {commit}')
    print(f'expected commit : {expected or "(not checked)"}')
    print(f'checkout commit : {src_head}')
    print(f'manifest sha256 : {m.get("binary", {}).get("sha256")}')
    print(f'sha256(openbox-host): {actual}')
    print(f'platform        : macOS {plat.get("os")} {plat.get("arch")}; {m.get("binary", {}).get("rustc")}')
    print(f'source files    : {len(recorded)} recorded, {len(want)} expected; '
          f'mismatched {mismatched[:5]}, missing {missing[:5]}, extra {extra[:5]}')
    print(f'steps           : {len(results)}, not PASS: {not_pass[:10]}')
    print(f'offline tests   : {len(ran)} ran, {len(listed)} listed; '
          f'unrun {sorted(listed - ran)}, unlisted {sorted(ran - listed)}')
    checks = {
        'status is passed': m.get('status') == 'passed',
        'every step PASS': bool(results) and not not_pass,
        'commit matches expected': expected is None or commit == expected,
        'checkout is the manifest commit': commit == src_head,
        'binary present': actual is not None,
        'binary sha256 matches manifest': actual is not None and actual == m.get('binary', {}).get('sha256'),
        'source digests match checkout': bool(recorded) and not (mismatched or missing or extra),
        'offline tests match the list': bool(listed) and ran == listed,
        'platform is macOS arm64': plat.get('arch') == 'arm64' and bool(re.match(r'\d+(\.\d+)*$', str(plat.get('os')))),
    }
    for name, ok in checks.items():
        print(f'{"ok  " if ok else "FAIL"} {name}')
    sys.exit(0 if all(checks.values()) else 1)


if __name__ == '__main__':
    main()
