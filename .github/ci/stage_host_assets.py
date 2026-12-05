#!/usr/bin/env python3
"""Stage the pinned native closure for the Host offline suite.

Usage: stage_host_assets.py <spec.json> <download-cache-dir> <assets-dir>

Every archive is verified by SHA-256 before it is opened, and only the listed
members are extracted; each extracted member is verified again. A digest
mismatch is fatal. The download cache may be restored from a previous run; a
cached archive with the wrong digest is discarded and fetched again.
"""
import hashlib
import json
import os
from pathlib import Path
import stat
import sys
import tarfile
import time
import urllib.request
import zipfile


def sha256(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def fetch(url, digest, cache):
    target = cache / digest
    if target.is_file() and sha256(target) == digest:
        print(f'cached  {url}', flush=True)
        return target
    partial = cache / (digest + '.partial')
    for attempt in range(1, 4):
        print(f'fetch   {url} (attempt {attempt})', flush=True)
        try:
            with urllib.request.urlopen(url, timeout=120) as response, partial.open('wb') as out:
                while chunk := response.read(1 << 20):
                    out.write(chunk)
            break
        except OSError as error:
            # Transport errors only; a digest mismatch below is never retried.
            if attempt == 3:
                raise
            print(f'        {error}; retrying in {10 * attempt}s', flush=True)
            time.sleep(10 * attempt)
    actual = sha256(partial)
    if actual != digest:
        partial.unlink()
        raise SystemExit(f'archive digest mismatch for {url}: {actual}')
    partial.replace(target)
    return target


def extract(archive, members, dest):
    wanted = {m['entry']: m for m in members}
    found = set()
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as z:
            for info in z.infolist():
                if info.filename in wanted:
                    if not stat.S_ISREG(info.external_attr >> 16):
                        raise SystemExit(f'not a regular file: {info.filename}')
                    with z.open(info) as src:
                        write(src, wanted[info.filename], dest)
                    found.add(info.filename)
    else:
        with tarfile.open(archive, 'r:*') as t:
            for info in t:
                if info.name in wanted:
                    if not info.isfile():
                        raise SystemExit(f'not a regular file: {info.name}')
                    with t.extractfile(info) as src:
                        write(src, wanted[info.name], dest)
                    found.add(info.name)
    missing = set(wanted) - found
    if missing:
        raise SystemExit(f'members missing from {archive.name}: {sorted(missing)}')


def write(src, member, dest):
    rel = Path(member['path'])
    if rel.is_absolute() or '..' in rel.parts:
        raise SystemExit(f'unsafe member path: {rel}')
    target = dest / rel
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists():
        target.unlink()
    h = hashlib.sha256()
    with target.open('xb') as out:
        while chunk := src.read(1 << 20):
            h.update(chunk)
            out.write(chunk)
    if h.hexdigest() != member['sha256']:
        target.unlink()
        raise SystemExit(f'member digest mismatch: {rel}: {h.hexdigest()}')
    target.chmod(0o755 if member.get('executable') else 0o644)


def main():
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    spec = json.loads(Path(sys.argv[1]).read_text())
    cache, dest = Path(sys.argv[2]), Path(sys.argv[3])
    cache.mkdir(parents=True, exist_ok=True)
    dest.mkdir(parents=True, exist_ok=True)
    for entry in spec['archives']:
        extract(fetch(entry['url'], entry['sha256'], cache), entry['members'], dest)
    # Drop cached archives that the current spec no longer names.
    keep = {e['sha256'] for e in spec['archives']}
    for stale in cache.iterdir():
        if stale.name not in keep:
            stale.unlink()
    print(f'staged {sum(len(e["members"]) for e in spec["archives"])} files into {dest}')


if __name__ == '__main__':
    main()
