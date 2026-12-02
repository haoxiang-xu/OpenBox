#!/usr/bin/env python3
"""Two-instance fixed offline VZ isolation and lifecycle experiment."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import signal
import stat
import subprocess
import tempfile
import time
import zlib

import lab
import readonly_block

CONTRACT = {'version': 1, 'fixture': 'two_private_instances', 'vfkit_sha256': lab.VFKIT[1],
            'iso_sha256': lab.ISO[1], 'network': 'none', 'credentials': False,
            'host_mounts': [], 'readonly_input': True, 'private_state': True,
            'cpus': 2, 'memory_mib': 256}


def parse_request(data):
    if len(data) > 4096:
        raise ValueError('request too large')
    def unique(pairs):
        out = {}
        for key, value in pairs:
            if key in out: raise ValueError('duplicate field')
            out[key] = value
        return out
    try:
        request = json.loads(data, object_pairs_hook=unique)
    except (UnicodeError, json.JSONDecodeError) as error:
        raise ValueError('invalid request') from error
    # JSON booleans and integers compare equal in Python: require exact types too.
    if not isinstance(request, dict) or set(request) != set(CONTRACT) or any(
        type(request[key]) is not type(value) or request[key] != value for key, value in CONTRACT.items()
    ):
        raise ValueError('unsupported guarantees')
    return request


def check_state(serial, token):
    text = re.sub(r'\x1b\[[0-9;]*m', '', serial.decode('utf-8', 'replace')).replace('\r', '')
    start, end = f'STATE_{token}_START\n', f'STATE_{token}_DONE\n'
    if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
        raise ValueError('state witness missing')
    if text.split(start, 1)[1].split(end, 1)[0].splitlines() != [f'VALUE={token}', 'PEER=absent']:
        raise ValueError('state leaked or mismatched')


def check_egress(serial, token):
    text = serial.decode('utf-8', 'replace').replace('\r', '')
    matches = re.findall(rf'^EGRESS_{re.escape(token)}=(unreachable|unknown|route_exists)$', text, re.M)
    if len(matches) != 1 or matches[0] == 'route_exists':
        raise ValueError('no-route negative check missing')
    return matches[0]


def prepare(scratch, iso):
    members = lab.iso_members(iso, scratch)
    decoder = zlib.decompressobj(31)
    image = decoder.decompress(members['boot/vmlinuz-virt'][51832:]) + decoder.flush()
    if not decoder.eof or image[56:60] != b'ARMd': raise ValueError('invalid kernel')
    lab.check_bytes(image, lab.IMAGE)
    archive = gzip.decompress(members['boot/initramfs-virt'])
    files, modules = lab.selected_newc(archive), readonly_block.modules_from_newc(archive)
    kernel = scratch / 'Image'; kernel.write_bytes(image)
    entries = [(name, stat.S_IFDIR | 0o755, b'') for name in ('usr', 'usr/bin', 'usr/lib', 'proc', 'sys', 'dev', 'tmp')]
    entries += [('lib', stat.S_IFLNK | 0o777, b'usr/lib'), ('usr/bin/sh', stat.S_IFLNK | 0o777, b'busybox')]
    entries += [(name, stat.S_IFREG | 0o755, value) for name, value in files.items()]
    entries += [(Path(name).name, stat.S_IFREG | 0o644, value) for name, value in modules.items()]
    return kernel, entries


def build_init(entries, scratch, nonce, script):
    canary = scratch / f'host-canary-{nonce}'; canary.write_text(nonce)
    init = lab.guest_init(canary, nonce)
    marker = f"printf 'OPENBOX_{nonce}_DONE\\n'".encode()
    if init.count(marker) != 1: raise ValueError('base init mismatch')
    init = init.replace(marker, script.encode() + marker)
    initrd = scratch / f'init-{nonce}.gz'
    initrd.write_bytes(lab.newc(entries + [('init', stat.S_IFREG | 0o755, init)]))
    return initrd, canary


def launch(vfkit, scratch, kernel, initrd, serial, disk=None):
    args = [str(vfkit), '--cpus', '2', '--memory', '256', '--bootloader',
            f'linux,kernel={kernel},initrd={initrd},cmdline=console=hvc0',
            '--device', f'virtio-serial,logFilePath={serial}']
    if disk is not None: args += ['--device', f'virtio-blk,path={disk},readonly']
    return subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, start_new_session=True,
                            env={'HOME': str(scratch), 'TMPDIR': str(scratch), 'PATH': '/usr/bin:/bin'})


def wait_marker(process, serial, marker, timeout=20):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if serial.exists() and marker in serial.read_bytes(): return
        if process.poll() is not None: raise ValueError('VM exited before ready')
        time.sleep(0.02)
    raise ValueError('VM ready timeout')


def stop_owned(process, sig):
    if process.poll() is not None: raise ValueError('VM exited before stop')
    try:
        os.killpg(process.pid, sig)
    except ProcessLookupError as error:
        raise ValueError('VM vanished before stop') from error
    try:
        status = process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=5)
        return {'request': 'accepted_locally', 'leader': 'force_killed_and_reaped', 'guest_child': 'unknown'}
    return {'request': 'sent', 'leader': 'exited_and_reaped', 'exit_code': status, 'guest_child': 'unknown'}


def run_experiment(vfkit, iso):
    lab.check_file(vfkit, lab.VFKIT); lab.check_file(iso, lab.ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-isolation-lab-', dir='/private/tmp') as directory:
        scratch = Path(directory); kernel, entries = prepare(scratch, iso)
        shared = secrets.token_hex(12); tokens = [secrets.token_hex(12), secrets.token_hex(12)]
        disk = scratch / 'input.img'; disk.write_bytes(shared.encode() + bytes(4096 - len(shared)))
        digest = hashlib.sha256(disk.read_bytes()).hexdigest()
        processes, serials, canaries = [], [], []
        first_launch = time.monotonic()
        try:
            for nonce, peer in ((tokens[0], tokens[1]), (tokens[1], tokens[0])):
                script = f'''/usr/bin/busybox insmod /virtio_mmio.ko
/usr/bin/busybox insmod /virtio_blk.ko
printf 'BLOCK_{shared}_START\\n'
printf 'DEVICE='; if [ -b /dev/vda ]; then printf 'present\\n'; else printf 'absent\\n'; fi
printf 'DATA='; /usr/bin/busybox dd if=/dev/vda bs=1 count={len(shared)} 2>/dev/null; printf '\\n'
printf 'RO='; /usr/bin/busybox cat /sys/block/vda/ro
printf 'WRITE='; if /usr/bin/busybox dd if=/dev/zero of=/dev/vda bs=512 count=1 2>/dev/null; then printf 'unexpected_success\\n'; else printf 'rejected\\n'; fi
printf 'BLOCK_{shared}_DONE\\n'
if /usr/bin/busybox ip route get 192.0.2.1 > /tmp/route-check 2>&1; then
  printf 'EGRESS_{nonce}=route_exists\\n'
elif /usr/bin/busybox grep -qi 'network.*unreachable' /tmp/route-check; then
  printf 'EGRESS_{nonce}=unreachable\\n'
else
  printf 'EGRESS_{nonce}=unknown\\n'
fi
/usr/bin/sh -c 'printf "{nonce}" > /tmp/state-{nonce}; printf "WRITER_{nonce}_READY:%s\\n" "$$"; /usr/bin/busybox sleep 5; printf "STATE_{nonce}_START\\nVALUE="; /usr/bin/busybox cat /tmp/state-{nonce}; printf "\\nPEER="; if [ -e /tmp/state-{peer} ]; then printf "present\\n"; else printf "absent\\n"; fi; printf "STATE_{nonce}_DONE\\n"' &
writer=$!
wait "$writer"
'''
                initrd, canary = build_init(entries, scratch, nonce, script)
                serial = scratch / f'serial-{nonce}'
                processes.append(launch(vfkit, scratch, kernel, initrd, serial, disk))
                serials.append(serial); canaries.append(canary)
            for process, serial, token in zip(processes, serials, tokens):
                wait_marker(process, serial, f'WRITER_{token}_READY'.encode())
            if time.monotonic() - first_launch >= 4:
                raise ValueError('guest writer overlap not established within window')
            writer_pids = []
            for serial, token in zip(serials, tokens):
                match = re.search(rb'WRITER_' + token.encode() + rb'_READY:([1-9][0-9]*)', serial.read_bytes())
                if match is None: raise ValueError('guest writer identity missing')
                writer_pids.append(int(match.group(1)))
            if any(process.poll() is not None for process in processes): raise ValueError('VMs did not overlap')
            for process in processes:
                if process.wait(timeout=15) != 0: raise ValueError('VM failed')
            observations, egress = [], []
            for serial, nonce, canary in zip(serials, tokens, canaries):
                data = serial.read_bytes()
                if len(data) > 1048576 or not canary.is_file(): raise ValueError('invalid serial or canary')
                observations.append(lab.parse_witness(data, nonce))
                readonly_block.block_witness(data, shared); check_state(data, nonce); egress.append(check_egress(data, nonce))
            if hashlib.sha256(disk.read_bytes()).hexdigest() != digest: raise ValueError('shared input changed')
            lifecycle = {}
            for kind, sig in (('cancel', signal.SIGTERM), ('timeout', signal.SIGKILL)):
                nonce = secrets.token_hex(12)
                script = f'''/usr/bin/busybox sleep 60 &
child=$!
if kill -0 "$child"; then printf 'CHILD_{nonce}_READY:%s\\n' "$child"; fi
wait "$child"
'''
                initrd, _ = build_init(entries, scratch, nonce, script)
                serial = scratch / f'serial-{nonce}'
                process = launch(vfkit, scratch, kernel, initrd, serial)
                processes.append(process)
                wait_marker(process, serial, f'CHILD_{nonce}_READY'.encode())
                child_match = re.search(rb'CHILD_' + nonce.encode() + rb'_READY:([1-9][0-9]*)', serial.read_bytes())
                if child_match is None: raise ValueError('guest child identity missing')
                if kind == 'timeout':
                    try: process.wait(timeout=0.25)
                    except subprocess.TimeoutExpired: pass
                    else: raise ValueError('VM ended before deadline')
                lifecycle[kind] = stop_owned(process, sig)
                lifecycle[kind]['guest_child_started'] = True
            return {'status': 'passed', 'scope': 'two_instance_vm_fixture_only',
                    'instances': 2, 'overlapping': True, 'input_readonly': True,
                    'guest_writer_pids': writer_pids,
                    'input_sha256_before': digest, 'input_sha256_after': digest,
                    'private_state': 'each_own_value_peer_absent', 'network_device': 'none',
                    'credentials': 'none', 'host_mounts': 'none', 'guest_cpu_count': 2,
                    'guest_memory_total_kib': [obs['memory_total_kib'] for obs in observations],
                    'egress_route_test': egress,
                    'configured_memory_mib': 256, 'normal_leaders': 'exited_and_reaped',
                    'normal_process_ids_distinct': len({p.pid for p in processes[:2]}) == 2,
                    'lifecycle': lifecycle}
        finally:
            for process in processes:
                if process.poll() is None:
                    try: os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError: pass
                    process.wait(timeout=5)


def handle(data, vfkit, iso):
    parse_request(data)
    return run_experiment(Path(vfkit), Path(iso))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vfkit', type=Path, required=True)
    parser.add_argument('--iso', type=Path, required=True)
    args = parser.parse_args()
    def interrupted(signum, _frame): raise InterruptedError(f'signal {signum}')
    handlers = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        import sys
        print(json.dumps(handle(sys.stdin.buffer.read(4097), args.vfkit, args.iso), sort_keys=True))
    except (OSError, ValueError, subprocess.SubprocessError, zlib.error, EOFError, IndexError) as error:
        print(json.dumps({'status': 'failed', 'scope': 'two_instance_vm_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__':
    main()
