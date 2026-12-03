#!/usr/bin/env python3
"""Independently check a downloaded evidence bundle.

Usage: verify_evidence.py <bundle-dir> [<expected-commit>]

Runs in a separate job on a different runner, after the bundle went through
artifact upload and download: the manifest must say passed, name the expected
commit, and the binary in the bundle must hash to the recorded SHA-256.
"""
import hashlib
import json
from pathlib import Path
import sys


def main():
    if len(sys.argv) not in (2, 3):
        raise SystemExit(__doc__)
    bundle = Path(sys.argv[1])
    expected = sys.argv[2] if len(sys.argv) == 3 and sys.argv[2] else None
    manifest = json.loads((bundle / 'MANIFEST.json').read_text())
    binary = bundle / 'openbox-host'
    actual = hashlib.sha256(binary.read_bytes()).hexdigest() if binary.is_file() else None
    checks = {
        'status is passed': manifest.get('status') == 'passed',
        'commit matches': expected is None or manifest['source'].get('commit') == expected,
        'binary present': actual is not None,
        'binary sha256 matches manifest': actual is not None and actual == manifest.get('binary', {}).get('sha256'),
    }
    print(f'manifest status : {manifest.get("status")}')
    print(f'manifest commit : {manifest["source"].get("commit")}')
    print(f'expected commit : {expected or "(not checked)"}')
    print(f'manifest sha256 : {manifest.get("binary", {}).get("sha256")}')
    print(f'sha256(openbox-host): {actual}')
    for name, ok in checks.items():
        print(f'{"ok  " if ok else "FAIL"} {name}')
    sys.exit(0 if all(checks.values()) else 1)


if __name__ == '__main__':
    main()
