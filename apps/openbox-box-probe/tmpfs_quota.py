#!/usr/bin/env python3
"""Bounded synthetic guest tmpfs quota experiment; no host filesystem share."""
import argparse
import json
from pathlib import Path
import secrets
import signal
import subprocess
import tempfile
import zlib

import isolation_lab
import lab


def check_quota(data, nonce):
    text = data.decode('utf-8', 'replace').replace('\r', '')
    start, end = f'QUOTA_{nonce}_START\n', f'QUOTA_{nonce}_DONE\n'
    if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
        raise ValueError('quota witness missing')
    lines = text.split(start, 1)[1].split(end, 1)[0].splitlines()
    if lines != ['BEFORE=16:0:16', 'WRITE=failed', 'ERROR=enospc', 'AFTER=16:16:0']:
        raise ValueError('quota evidence mismatch')


def run(vfkit, iso):
    lab.check_file(vfkit, lab.VFKIT); lab.check_file(iso, lab.ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-tmpfs-quota-', dir='/private/tmp') as directory:
        scratch = Path(directory); kernel, entries = isolation_lab.prepare(scratch, iso)
        nonce = secrets.token_hex(12)
        script = f'''/usr/bin/busybox mkdir /tmp/quota
if /usr/bin/busybox mount -t tmpfs -o size=16k tmpfs /tmp/quota; then
  printf 'QUOTA_{nonce}_START\\n'
  printf 'BEFORE='; /usr/bin/busybox df -k /tmp/quota | /usr/bin/busybox awk 'NR==2 {{print $2 ":" $3 ":" $4}}'
  if /usr/bin/busybox dd if=/dev/zero of=/tmp/quota/fill bs=1024 count=32 2>/quota-error; then printf 'WRITE=unexpected\\n'; else printf 'WRITE=failed\\n'; fi
  if /usr/bin/busybox grep -qi 'no space left on device' /quota-error; then printf 'ERROR=enospc\\n'; else printf 'ERROR=unknown\\n'; fi
  printf 'AFTER='; /usr/bin/busybox df -k /tmp/quota | /usr/bin/busybox awk 'NR==2 {{print $2 ":" $3 ":" $4}}'
  printf 'QUOTA_{nonce}_DONE\\n'
fi
'''
        init, canary = isolation_lab.build_init(entries, scratch, nonce, script)
        serial = scratch / 'serial'
        process = isolation_lab.launch(vfkit, scratch, kernel, init, serial)
        try:
            if lab.wait_owned(process) != 0 or not canary.is_file() or not serial.is_file() or serial.stat().st_size > 1048576:
                raise ValueError('VM exit or serial invalid')
            data = serial.read_bytes()
            guest = lab.parse_witness(data, nonce)
            check_quota(data, nonce)
            return {'status': 'passed', 'scope': 'guest_tmpfs_quota_fixture_only',
                    'guest_tmpfs_size_kib': 16, 'before_used_kib': 0, 'after_used_kib': 16,
                    'overflow_write': 'enospc', 'host_mounts': 'none', 'network_device': 'none',
                    'credentials': 'none', 'guest': guest, 'process': 'exited_and_reaped'}
        finally:
            if process.poll() is None:
                import os
                try: os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vfkit', type=Path, required=True)
    parser.add_argument('--iso', type=Path, required=True)
    args = parser.parse_args()
    def interrupted(signum, _frame): raise InterruptedError(f'signal {signum}')
    handlers = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        print(json.dumps(run(args.vfkit, args.iso), sort_keys=True))
    except (OSError, ValueError, subprocess.SubprocessError, zlib.error, EOFError, IndexError) as error:
        print(json.dumps({'status': 'failed', 'scope': 'guest_tmpfs_quota_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__':
    main()
