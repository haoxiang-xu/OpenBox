#!/usr/bin/env python3
"""Fixed guest-child graceful Stop over a private vfkit serial PTY."""
import argparse
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import signal
import subprocess
import tempfile
import time
import zlib

import isolation_lab
import lab


def validate_frame(line, nonce, kind):
    line = line.rstrip(b'\r\n')
    match = re.fullmatch(fr'{kind}_{nonce}:([1-9][0-9]*)'.encode(), line)
    if not match:
        raise ValueError('invalid guest control frame')
    return int(match.group(1))


def read_frame(fd, buffer, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if b'\n' in buffer:
            line, rest = buffer.split(b'\n', 1)
            return line, rest
        if not select.select([fd], [], [], max(0, deadline - time.monotonic()))[0]: break
        chunk = os.read(fd, 4096)
        if not chunk: break
        buffer += chunk
        if len(buffer) > 4096: raise ValueError('oversized control frame')
    raise ValueError('control frame timeout')


def stop_reap(process):
    if process.poll() is None:
        try: os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError: pass
        process.wait(timeout=5)


def assert_group_gone(pid):
    try:
        os.killpg(pid, 0)
    except ProcessLookupError:
        return
    raise ValueError('owned process group remains')


def run(vfkit, iso):
    lab.check_file(vfkit, lab.VFKIT); lab.check_file(iso, lab.ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-graceful-stop-', dir='/private/tmp') as directory:
        scratch = Path(directory); kernel, entries = isolation_lab.prepare(scratch, iso)
        a, b = secrets.token_hex(12), secrets.token_hex(12)
        # Fixed script accepts exactly one nonce-bound STOP frame; no command interpreter input.
        a_script = f'''(
exec </dev/hvc1 >/dev/hvc1 2>/dev/hvc1
/usr/bin/busybox stty -echo -echonl -onlcr </dev/hvc1
/usr/bin/busybox sleep 60 &
child=$!
if kill -0 "$child"; then printf 'READY_{a}:%s\\n' "$child"; else exit 1; fi
IFS= read -r input
if [ "$input" != 'STOP_{a}' ]; then printf 'REJECT_{a}:1\\n'; exit 1; fi
kill "$child" || exit 1
wait "$child" 2>/dev/null
if kill -0 "$child" 2>/dev/null; then printf 'STILL_{a}:%s\\n' "$child"; exit 1; fi
printf 'CLEAN_{a}:%s\\n' "$child"
)
'''
        b_script = f'''printf 'PEER_{b}_READY\\n'
/usr/bin/busybox sleep 5
printf 'PEER_{b}_DONE\\n'
'''
        init_a, canary_a = isolation_lab.build_init(entries, scratch, a, a_script)
        init_b, canary_b = isolation_lab.build_init(entries, scratch, b, b_script)
        serial_a, serial_b = scratch / 'a.log', scratch / 'b.log'
        master, slave = pty.openpty()
        processes = []
        try:
            peer = isolation_lab.launch(vfkit, scratch, kernel, init_b, serial_b)
            processes.append(peer)
            command = [str(vfkit), '--cpus', '2', '--memory', '256', '--bootloader',
                       f'linux,kernel={kernel},initrd={init_a},cmdline=console=hvc0 quiet loglevel=0',
                       '--device', f'virtio-serial,logFilePath={serial_a}',
                       '--device', 'virtio-serial,stdio']
            subject = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=subprocess.DEVNULL,
                                       start_new_session=True,
                                       env={'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin'})
            processes.append(subject)
            os.close(slave); slave = -1
            isolation_lab.wait_marker(peer, serial_b, f'PEER_{b}_READY'.encode())
            frame, buffer = read_frame(master, b'', 15)
            child_pid = validate_frame(frame, a, 'READY')
            if peer.poll() is not None or subject.poll() is not None: raise ValueError('instances did not overlap')
            frame_out = f'STOP_{a}\n'.encode()
            if os.write(master, frame_out) != len(frame_out): raise ValueError('partial control frame')
            frame, _ = read_frame(master, buffer, 15)
            if validate_frame(frame, a, 'CLEAN') != child_pid: raise ValueError('child identity mismatch')
            if subject.wait(timeout=10) != 0: raise ValueError('subject VM failed')
            assert_group_gone(subject.pid)
            if peer.poll() is not None: raise ValueError('peer ended before subject stopped')
            if peer.wait(timeout=10) != 0: raise ValueError('peer VM failed')
            assert_group_gone(peer.pid)
            if not canary_a.is_file() or not canary_b.is_file(): raise ValueError('host canary missing')
            data_a, data_b = serial_a.read_bytes(), serial_b.read_bytes()
            if max(len(data_a), len(data_b)) > 1048576 or data_b.count(f'PEER_{b}_DONE'.encode()) != 1:
                raise ValueError('peer completion invalid')
            guest_a, guest_b = lab.parse_witness(data_a, a), lab.parse_witness(data_b, b)
            return {'status': 'passed', 'scope': 'private_serial_graceful_stop_fixture_only',
                    'guest_child_started': True, 'guest_child_cleanup_receipt': 'killed_waited_absent',
                    'guest_child_pid': child_pid, 'subject': 'exited_reaped_group_gone',
                    'peer_after_subject': 'alive_then_exited_and_reaped',
                    'subject_guest': guest_a, 'peer_guest': guest_b,
                    'network_device': 'none', 'host_mounts': 'none', 'credentials': 'none'}
        finally:
            if slave >= 0: os.close(slave)
            os.close(master)
            for process in processes: stop_reap(process)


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
        print(json.dumps({'status': 'failed', 'scope': 'private_serial_graceful_stop_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__':
    main()
