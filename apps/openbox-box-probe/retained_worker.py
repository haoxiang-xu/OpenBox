#!/usr/bin/env python3
"""Private, bounded, offline ACP lifecycle probe. No model or credential operations."""
import argparse
import json
import os
import pty
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import time
import tty
import zlib
from pathlib import Path

import engine_readiness as readiness
import lab

MAX_LINE = 4096
LEASE = 120


def guest_probe(engine, nonce):
    source = readiness.guest_probe(engine).decode()
    source = source.replace('/usr/bin/busybox kill "$pid" 2>/dev/null || :', f'''
printf 'READY {nonce} %s\\n' "$kind"
while IFS= read -r command; do
  case "$command" in
    'STATUS {nonce}')
      if /usr/bin/busybox kill -0 "$pid" 2>/dev/null && [ "$(/usr/bin/busybox awk '{{print $3}}' /proc/$pid/stat 2>/dev/null)" != Z ]; then printf 'STATUS {nonce} alive\\n'; else printf 'STATUS {nonce} dead\\n'; fi ;;
    'CLOSE {nonce}') break ;;
    *) break ;;
  esac
done
/usr/bin/busybox kill -KILL "$pid" 2>/dev/null || :
wait "$pid" 2>/dev/null || :
if /usr/bin/busybox kill -0 "$pid" 2>/dev/null; then exit 1; fi
printf "CLOSED {nonce}\\n"
''')
    return source.encode()


def guest_init(nonce, canary):
    return f'''#!/usr/bin/sh
/usr/bin/busybox mount -t proc proc /proc
/usr/bin/busybox mount -t sysfs sysfs /sys
/usr/bin/busybox mount -t devtmpfs devtmpfs /dev
exec </dev/hvc1 >/dev/hvc1 2>/dev/hvc1
/usr/bin/busybox stty -echo -echonl -onlcr </dev/hvc1
if [ "$(/usr/bin/busybox ls -1 /sys/class/net)" != lo ] || [ -e '{canary}' ]; then /usr/bin/busybox poweroff -f; fi
/usr/bin/busybox timeout -s KILL {LEASE} /usr/bin/sh /probe
/usr/bin/busybox poweroff -f
'''.encode()


def stage(scratch, iso, assets, engine, nonce):
    if not assets.is_absolute() or not assets.is_dir() or assets.is_symlink():
        raise ValueError('invalid assets')
    selected = {**readiness.COMMON, **readiness.ENGINES[engine]['files']}
    for name, expected in selected.items(): readiness.check_asset(assets, name, expected)
    canary = scratch / ('host-only-' + nonce); canary.write_text(nonce)
    return readiness.stage_guest(scratch, iso, assets, selected, guest_probe(engine, nonce), guest_init(nonce, canary))


def read_line(fd, deadline, buffer):
    while b'\n' not in buffer:
        remaining = deadline - time.monotonic()
        if remaining <= 0: raise TimeoutError('line timeout')
        if not select.select([fd], [], [], remaining)[0]: raise TimeoutError('line timeout')
        chunk = os.read(fd, MAX_LINE + 1)
        if not chunk: raise EOFError()
        buffer += chunk
        if len(buffer) > MAX_LINE: raise ValueError('line limit')
    line, buffer = buffer.split(b'\n', 1)
    return line.decode('ascii'), buffer


def unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result: raise ValueError('duplicate key')
        result[key] = value
    return result


def emit(value):
    print(json.dumps(value, sort_keys=True), flush=True)


def serve(vfkit, iso, assets, engine):
    lab.check_file(vfkit, lab.VFKIT); lab.check_file(iso, lab.ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-retained-', dir='/private/tmp') as directory:
        scratch = Path(directory); nonce = secrets.token_hex(12)
        kernel, initrd, digest = stage(scratch, iso, assets, engine, nonce)
        master, slave = pty.openpty()
        tty.setraw(slave)
        proc = None; closed_id = None; buffer = b''; deadline = time.monotonic() + LEASE
        try:
            cmd = [str(vfkit), '--cpus', '2', '--memory', '2048', '--bootloader', f'linux,kernel={kernel},initrd={initrd},cmdline=console=hvc0', '--device', f'virtio-serial,logFilePath={scratch / "serial.log"}', '--device', 'virtio-serial,stdio']
            mask = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT, signal.SIGTERM})
            try:
                proc = subprocess.Popen(cmd, stdin=slave, stdout=slave, stderr=subprocess.DEVNULL, start_new_session=True, env={'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin'})
            finally:
                signal.pthread_sigmask(signal.SIG_SETMASK, mask)
            os.close(slave); slave = -1
            expected = readiness.ENGINES[engine]['expected']
            lines = []
            while True:
                line, buffer = read_line(master, deadline, buffer)
                lines.append(line)
                if line == f'READY {nonce} {expected}': break
                if len(lines) > 6: raise ValueError('unexpected startup')
            if lines[:3] != ['INITIALIZE=OK', 'CHILD=observed', f'SESSION={expected}'] or len(lines) != 5 or not lines[3].startswith('NOTIFICATIONS='):
                raise ValueError('startup witness mismatch')
            if expected == 'AuthRequired':
                os.write(master, f'CLOSE {nonce}\n'.encode())
                response, buffer = read_line(master, min(deadline, time.monotonic()+5), buffer)
                if response != f'CLOSED {nonce}': raise ValueError('bad close')
                proc.wait(timeout=10)
                closed_id = -1
            else:
                emit({'event':'ready', 'engine':engine, 'session':expected, 'retained':True, 'initrd_sha256':digest, 'lease_seconds':LEASE})
            input_buffer = b''
            while closed_id is None:
                line, input_buffer = read_line(sys.stdin.fileno(), deadline, input_buffer)
                request = json.loads(line, object_pairs_hook=unique_pairs)
                if not isinstance(request, dict) or set(request) != {'id','op'} or type(request['id']) is not int or not 0 <= request['id'] <= 2147483647 or request['op'] not in ('status','close'):
                    raise ValueError('invalid request')
                op = request['op']; os.write(master, f'{op.upper()} {nonce}\n'.encode())
                response, buffer = read_line(master, min(deadline, time.monotonic()+5), buffer)
                if op == 'status':
                    if response not in (f'STATUS {nonce} alive', f'STATUS {nonce} dead'): raise ValueError('bad status')
                    emit({'id':request['id'], 'event':'status', 'adapter':response.rsplit(' ', 1)[1], 'vm':'alive'})
                else:
                    if response != f'CLOSED {nonce}': raise ValueError('bad close')
                    proc.wait(timeout=10)
                    closed_id = request['id']
                    break
        finally:
            if slave >= 0: os.close(slave)
            os.close(master)
            if proc:
                try: os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                proc.wait(timeout=5)
                try: os.killpg(proc.pid, 0)
                except ProcessLookupError: pass
                else: raise RuntimeError('process group remains')
        if closed_id is not None:
            if proc.returncode != 0: raise RuntimeError('VM exit failed')
            if closed_id == -1:
                emit({'event':'auth_required', 'engine':engine, 'retained':False, 'vm':'exited', 'group':'gone', 'initrd_sha256':digest})
            else:
                emit({'id':closed_id, 'event':'closed', 'vm':'exited', 'group':'gone'})


def main():
    parser = argparse.ArgumentParser()
    for name in ('vfkit','iso','assets'): parser.add_argument('--'+name, type=Path, required=True)
    parser.add_argument('--engine', choices=readiness.ENGINES, required=True)
    args = parser.parse_args()
    def stop(_signum, _frame): raise InterruptedError()
    signal.signal(signal.SIGTERM, stop); signal.signal(signal.SIGINT, stop)
    try: serve(args.vfkit, args.iso, args.assets, args.engine)
    except (OSError, ValueError, EOFError, TimeoutError, RuntimeError, subprocess.SubprocessError, InterruptedError, zlib.error) as error:
        emit({'event':'failed', 'reason':type(error).__name__}); sys.exit(1)

if __name__ == '__main__': main()
