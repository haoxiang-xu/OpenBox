#!/usr/bin/env python3
"""Synthetic VZ read-only block experiment, separate from the base boot lab."""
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
import zlib

import lab
from callable_contract import FIXTURE_DIGEST, MAX_BYTES, MODULES


def modules_from_newc(data):
    found, offset, ended = {}, 0, False
    while offset + 110 <= len(data):
        header = data[offset:offset + 110]
        if header[:6] not in (b'070701', b'070702'):
            raise ValueError('invalid newc header')
        fields = [int(header[i:i + 8], 16) for i in range(6, 110, 8)]
        mode, size, namesize = fields[1], fields[6], fields[11]
        start, end = offset + 110, offset + 110 + namesize
        if not namesize or end > len(data) or data[end - 1] != 0:
            raise ValueError('invalid newc name')
        name = data[start:end - 1].decode('utf-8')
        payload = (end + 3) & ~3
        if payload + size > len(data):
            raise ValueError('truncated newc member')
        if name == 'TRAILER!!!':
            ended = True
            break
        if name in MODULES:
            if name in found or not stat.S_ISREG(mode):
                raise ValueError('duplicate or nonregular module')
            content = data[payload:payload + size]
            lab.check_bytes(content, MODULES[name])
            found[name] = content
        offset = (payload + size + 3) & ~3
    if not ended or set(found) != set(MODULES):
        raise ValueError('missing module')
    return found


def block_witness(serial, token):
    text = re.sub(r'\x1b\[[0-9;]*m', '', serial.decode('utf-8', 'replace')).replace('\r', '')
    start, end = f'BLOCK_{token}_START\n', f'BLOCK_{token}_DONE\n'
    if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
        raise ValueError('missing block witness')
    witness = text.split(start, 1)[1].split(end, 1)[0].splitlines()
    if witness != ['DEVICE=present', f'DATA={token}', 'RO=1', 'WRITE=rejected']:
        raise ValueError('block witness mismatch')


def callable_witness(serial, nonce, identifier, content):
    text = re.sub(r'\x1b\[[0-9;]*m', '', serial.decode('utf-8', 'replace')).replace('\r', '')
    start, end = f'CALL_{nonce}_START\n', f'CALL_{nonce}_DONE\n'
    if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
        raise ValueError('missing callable witness')
    digest = hashlib.sha256(content).hexdigest()
    if text.split(start, 1)[1].split(end, 1)[0].splitlines() != [f'ID={identifier}', f'DIGEST={digest}']:
        raise ValueError('callable identity or digest mismatch')
    return digest


def run(vfkit, iso, callable_input=None):
    if callable_input is not None:
        if not isinstance(callable_input, tuple) or len(callable_input) != 2:
            raise ValueError('invalid callable input')
        identifier, content = callable_input
        if not isinstance(identifier, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,64}', identifier) or not isinstance(content, bytes) or len(content) > MAX_BYTES:
            raise ValueError('invalid callable input')
    lab.check_file(vfkit, lab.VFKIT)
    lab.check_file(iso, lab.ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-readonly-block-', dir='/private/tmp') as directory:
        scratch = Path(directory)
        nonce = secrets.token_hex(12)
        canary, disk = scratch / f'host-canary-{nonce}', scratch / 'block.img'
        canary.write_text(nonce)
        disk_content = nonce.encode() + bytes(512 - len(nonce))
        if callable_input is not None:
            disk_content += content
        disk.write_bytes(disk_content + bytes((-len(disk_content)) % 4096))
        original = hashlib.sha256(disk.read_bytes()).hexdigest()
        members = lab.iso_members(iso, scratch)
        d = zlib.decompressobj(31)
        image = d.decompress(members['boot/vmlinuz-virt'][51832:]) + d.flush()
        if not d.eof or image[56:60] != b'ARMd':
            raise ValueError('invalid ARM64 kernel')
        lab.check_bytes(image, lab.IMAGE)
        archive = gzip.decompress(members['boot/initramfs-virt'])
        files, modules = lab.selected_newc(archive), modules_from_newc(archive)
        block_script = f'''/usr/bin/busybox insmod /virtio_mmio.ko
/usr/bin/busybox insmod /virtio_blk.ko
printf 'BLOCK_{nonce}_START\\n'
printf 'DEVICE='; if [ -b /dev/vda ]; then printf 'present\\n'; else printf 'absent\\n'; fi
printf 'DATA='; /usr/bin/busybox dd if=/dev/vda bs=1 count={len(nonce)} 2>/dev/null; printf '\\n'
printf 'RO='; /usr/bin/busybox cat /sys/block/vda/ro
printf 'WRITE='; if /usr/bin/busybox dd if=/dev/zero of=/dev/vda bs=512 count=1 2>/dev/null; then printf 'unexpected_success\\n'; else printf 'rejected\\n'; fi
printf 'BLOCK_{nonce}_DONE\\n'
'''.encode()
        init = lab.guest_init(canary, nonce)
        marker = f"printf 'OPENBOX_{nonce}_DONE\\n'".encode()
        if init.count(marker) != 1:
            raise ValueError('invalid base init')
        init = init.replace(marker, block_script + marker)
        if callable_input is not None:
            call_script = f'''printf 'CALL_{nonce}_START\\n'
printf 'ID={identifier}\\n'
if /usr/bin/busybox dd if=/dev/vda of=/tmp/input bs=1 skip=512 count={len(content)} 2>/dev/null; then
  set -- $(/usr/bin/busybox sha256sum /tmp/input)
  printf 'DIGEST=%s\\n' "$1"
else
  printf 'DIGEST=read_failed\\n'
fi
printf 'CALL_{nonce}_DONE\\n'
'''.encode()
            init = init.replace(marker, call_script + marker)
        entries = [(name, stat.S_IFDIR | 0o755, b'') for name in ('usr', 'usr/bin', 'usr/lib', 'proc', 'sys', 'dev', 'tmp')]
        entries += [('lib', stat.S_IFLNK | 0o777, b'usr/lib'), ('usr/bin/sh', stat.S_IFLNK | 0o777, b'busybox')]
        entries += [(name, stat.S_IFREG | 0o755, content) for name, content in files.items()]
        entries += [(Path(name).name, stat.S_IFREG | 0o644, content) for name, content in modules.items()]
        entries += [('init', stat.S_IFREG | 0o755, init)]
        kernel, initrd, serial = scratch / 'Image', scratch / 'initramfs.gz', scratch / 'serial.log'
        kernel.write_bytes(image); initrd.write_bytes(lab.newc(entries))
        cmd = [str(vfkit), '--cpus', '2', '--memory', '256', '--bootloader',
               f'linux,kernel={kernel},initrd={initrd},cmdline=console=hvc0',
               '--device', f'virtio-serial,logFilePath={serial}',
               '--device', f'virtio-blk,path={disk},readonly']
        proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                start_new_session=True, env={'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin'})
        if lab.wait_owned(proc) != 0 or not serial.is_file() or serial.stat().st_size > 1048576:
            raise ValueError('VM exit or serial invalid')
        after = hashlib.sha256(disk.read_bytes()).hexdigest()
        if after != original or not canary.is_file():
            raise ValueError('host artifact changed')
        data = serial.read_bytes()
        guest = lab.parse_witness(data, nonce)
        block_witness(data, nonce)
        result = {'status': 'passed', 'scope': 'synthetic_readonly_block_fixture_only',
                'vfkit_sha256': lab.VFKIT[1], 'iso_sha256': lab.ISO[1],
                'kernel_sha256': lab.IMAGE[1], 'disk_size_bytes': len(disk_content) + ((-len(disk_content)) % 4096),
                'disk_sha256_before': original, 'disk_sha256_after': after,
                'guest_block': {'read': 'matched', 'readonly_flag': True, 'write': 'rejected'},
                'guest': guest, 'network_device': 'none', 'shared_directory': 'none',
                'rest': 'disabled', 'process': 'exited_and_reaped'}
        if callable_input is not None:
            digest = callable_witness(data, nonce, identifier, content)
            result['callable'] = {'status': 'completed', 'scope': 'passive_callable_fixture_only',
                                  'request_id': identifier, 'fixture': 'sha256_bytes', 'fixture_revision': 1,
                                  'fixture_digest': FIXTURE_DIGEST, 'input_bytes': len(content),
                                  'algorithm': 'sha256', 'digest': digest}
        return result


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
        print(json.dumps({'status': 'failed', 'scope': 'synthetic_readonly_block_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__':
    main()
