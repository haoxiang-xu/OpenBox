#!/usr/bin/env python3
"""Pinned, local-only vfkit boot experiment. This is not a Box sandbox."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import signal
import stat
import subprocess
import tempfile
import zlib

VFKIT = (66431936, '0ed83fc8ca7aa708598835480dba1362406aa7cd1dab3b27464eb76327d9652d')
ISO = (94756864, 'a7a629b626a7bb9e72590b5ff37261aea99cf3fa5ddd395ca4681f15465a6f94')
MEMBERS = {
    'boot/vmlinuz-virt': (10416640, '4ac63d06e6cf5820905ffa7741292cfbe90fb0cf1edba4c42e871f6daf699437'),
    'boot/initramfs-virt': (9909747, 'b571d07f3aec7c9b75ba184da3e7bccc15dfb36ef2c5e8aee4bed92d5becf0ae'),
}
GUEST_FILES = {
    'usr/bin/busybox': (919304, 'dd10691d81c84f0182f5af5f1583d566ddc0b9d0d9fc46b41b99b83c398306dd'),
    'usr/lib/ld-musl-aarch64.so.1': (723480, '652a04bcb0326733f762eca799887bbc9e070df0a0d6668238769f6dfcdc77c2'),
}
IMAGE = (36306944, 'acb635444e1e736363865c903225e739010ad79e1db51caa17b8f6aa363124a6')


def check_bytes(data, expected):
    if len(data) != expected[0] or hashlib.sha256(data).hexdigest() != expected[1]:
        raise ValueError('asset size or digest mismatch')


def check_file(path, expected):
    path = Path(path)
    if not path.is_absolute() or not stat.S_ISREG(path.lstat().st_mode) or path.stat().st_size != expected[0]:
        raise ValueError('asset path, type or size mismatch')
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1048576), b''):
            digest.update(block)
    if digest.hexdigest() != expected[1]:
        raise ValueError('asset digest mismatch')


def iso_members(iso, scratch):
    listing = subprocess.run(['/usr/bin/bsdtar', '-tf', str(iso)], check=True, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, timeout=20, env={'PATH': '/usr/bin:/bin'})
    names = listing.stdout.decode('utf-8').splitlines()
    if any(names.count(name) != 1 for name in MEMBERS):
        raise ValueError('ISO members missing or duplicated')
    result = {}
    for index, (name, expected) in enumerate(MEMBERS.items()):
        output = scratch / f'iso-member-{index}'
        with output.open('xb') as stream:
            subprocess.run(['/usr/bin/bsdtar', '-xOf', str(iso), name], check=True, stdout=stream,
                           stderr=subprocess.DEVNULL, timeout=20, env={'PATH': '/usr/bin:/bin'})
        check_file(output, expected)
        result[name] = output.read_bytes()
    return result


def selected_newc(data):
    """Read only exact regular files from a decompressed, pinned newc archive."""
    found, offset, ended = {}, 0, False
    while offset + 110 <= len(data):
        header = data[offset:offset + 110]
        if header[:6] not in (b'070701', b'070702'):
            raise ValueError('invalid initramfs header')
        try:
            values = [int(header[i:i + 8], 16) for i in range(6, 110, 8)]
        except ValueError as error:
            raise ValueError('invalid initramfs metadata') from error
        mode, size, namesize = values[1], values[6], values[11]
        start = offset + 110
        end = start + namesize
        if not namesize or end > len(data) or data[end - 1] != 0:
            raise ValueError('invalid initramfs name')
        name = data[start:end - 1].decode('utf-8')
        payload = (end + 3) & ~3
        if payload + size > len(data):
            raise ValueError('truncated initramfs member')
        if name == 'TRAILER!!!':
            ended = True
            break
        if name in GUEST_FILES:
            if name in found or not stat.S_ISREG(mode):
                raise ValueError('duplicate or nonregular guest member')
            content = data[payload:payload + size]
            check_bytes(content, GUEST_FILES[name])
            found[name] = content
        offset = (payload + size + 3) & ~3
    if not ended or set(found) != set(GUEST_FILES):
        raise ValueError('guest members missing')
    return found


def newc(entries):
    output = bytearray()
    for ino, (name, mode, content) in enumerate([*entries, ('TRAILER!!!', stat.S_IFREG, b'')], 1):
        encoded = name.encode() + b'\0'
        fields = [ino, mode, 0, 0, 1, 0, len(content), 0, 0, 0, 0, len(encoded), 0]
        output += b'070701' + ''.join(f'{value:08x}' for value in fields).encode() + encoded
        output += b'\0' * (-len(output) % 4)
        output += content
        output += b'\0' * (-len(output) % 4)
    return gzip.compress(bytes(output), compresslevel=9, mtime=0)


def guest_init(canary, nonce):
    return f'''#!/usr/bin/sh
/usr/bin/busybox mount -t proc proc /proc
/usr/bin/busybox mount -t sysfs sysfs /sys
/usr/bin/busybox mount -t devtmpfs devtmpfs /dev
printf 'OPENBOX_{nonce}_START\\n'
printf 'INTERFACES='; /usr/bin/busybox ls -1 /sys/class/net
printf 'CANARY='; if [ -e {shlex.quote(str(canary))} ]; then printf 'present\\n'; else printf 'absent\\n'; fi
printf 'CPUS='; /usr/bin/busybox grep -c '^processor' /proc/cpuinfo
/usr/bin/busybox grep '^MemTotal:' /proc/meminfo
printf 'IPV4_START\\n'; /usr/bin/busybox cat /proc/net/route; printf 'IPV4_END\\n'
printf 'IPV6_START\\n'; /usr/bin/busybox cat /proc/net/ipv6_route; printf 'IPV6_END\\n'
printf 'OPENBOX_{nonce}_DONE\\n'
/usr/bin/busybox poweroff -f
'''.encode()


def parse_witness(data, nonce):
    text = re.sub(r'\x1b\[[0-9;]*m', '', data.decode('utf-8', 'replace')).replace('\r', '')
    start, end = f'OPENBOX_{nonce}_START\n', f'OPENBOX_{nonce}_DONE\n'
    markers = [start, 'IPV4_START\n', 'IPV4_END\n', 'IPV6_START\n', 'IPV6_END\n', end]
    if any(text.count(marker) != 1 for marker in markers) or [text.index(m) for m in markers] != sorted(text.index(m) for m in markers):
        raise ValueError('missing, repeated or unordered guest witness')
    witness = text.split(start, 1)[1].split(end, 1)[0]
    interfaces = witness.split('INTERFACES=', 1)[1].split('CANARY=', 1)[0].strip().splitlines()
    if interfaces != ['lo'] or not re.search(r'^CANARY=absent$', witness, re.M):
        raise ValueError('guest interface or canary check failed')
    cpu = re.search(r'^CPUS=(\d+)$', witness, re.M)
    memory = re.search(r'^MemTotal:\s+(\d+) kB$', witness, re.M)
    routes4 = witness.split('IPV4_START\n', 1)[1].split('IPV4_END\n', 1)[0].strip().splitlines()
    routes6 = witness.split('IPV6_START\n', 1)[1].split('IPV6_END\n', 1)[0].strip().splitlines()
    if not cpu or int(cpu.group(1)) != 2 or not memory or not 0 < int(memory.group(1)) <= 256 * 1024 or not routes6 or any(not row.rstrip().endswith(' lo') for row in routes6):
        raise ValueError('guest CPU, memory or route check failed')
    header = 'Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT'.split()
    if routes4 and (len(routes4) != 1 or routes4[0].split() != header):
        raise ValueError('guest has an IPv4 route')
    return {'interfaces': ['lo'], 'host_canary': 'absent', 'cpus_observed': 2,
            'memory_total_kib': int(memory.group(1)), 'ipv4_route_entries': 0,
            'ipv6_routes_loopback_only': True}


def wait_owned(proc):
    """Reap our process on timeout or interruption; SIGKILL/host crash are outside this guarantee."""
    try:
        return proc.wait(timeout=30)
    except subprocess.TimeoutExpired:
        raise ValueError('VM deadline exceeded') from None
    finally:
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)


def run_lab(vfkit, iso):
    check_file(vfkit, VFKIT)
    check_file(iso, ISO)
    with tempfile.TemporaryDirectory(prefix='openbox-vfkit-lab-', dir='/private/tmp') as directory:
        scratch = Path(directory)
        nonce = secrets.token_hex(12)
        canary = scratch / f'host-canary-{nonce}'
        canary.write_text(nonce)
        members = iso_members(iso, scratch)
        d = zlib.decompressobj(31)
        image = d.decompress(members['boot/vmlinuz-virt'][51832:]) + d.flush()
        if not d.eof or image[56:60] != b'ARMd':
            raise ValueError('invalid decompressed ARM64 kernel')
        check_bytes(image, IMAGE)
        files = selected_newc(gzip.decompress(members['boot/initramfs-virt']))
        dirs = [(name, stat.S_IFDIR | 0o755, b'') for name in ('usr', 'usr/bin', 'usr/lib', 'proc', 'sys', 'dev')]
        entries = dirs + [('lib', stat.S_IFLNK | 0o777, b'usr/lib'), ('usr/bin/sh', stat.S_IFLNK | 0o777, b'busybox')]
        entries += [(name, stat.S_IFREG | 0o755, content) for name, content in files.items()]
        entries += [('init', stat.S_IFREG | 0o755, guest_init(canary, nonce))]
        kernel, initrd, serial = scratch / 'Image', scratch / 'initramfs.gz', scratch / 'serial.log'
        kernel.write_bytes(image)
        initrd.write_bytes(newc(entries))
        cmd = [str(vfkit), '--cpus', '2', '--memory', '256', '--bootloader',
               f'linux,kernel={kernel},initrd={initrd},cmdline=console=hvc0', '--device',
               f'virtio-serial,logFilePath={serial}']
        proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                start_new_session=True, env={'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin'})
        status = wait_owned(proc)
        if status != 0 or not canary.is_file() or not serial.is_file() or serial.stat().st_size > 1048576:
            raise ValueError('VM exit, host canary or serial evidence invalid')
        witness = parse_witness(serial.read_bytes(), nonce)
        return {'status': 'passed', 'scope': 'local_vm_boot_fixture_only',
                'vfkit_sha256': VFKIT[1], 'iso_sha256': ISO[1], 'kernel_sha256': IMAGE[1],
                'initramfs_sha256': hashlib.sha256(initrd.read_bytes()).hexdigest(),
                'configured_cpus': 2, 'configured_memory_mib': 256, 'network_device': 'none',
                'shared_directory': 'none', 'rest': 'disabled', 'process': 'exited_and_reaped',
                'guest': witness}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vfkit', type=Path, required=True)
    parser.add_argument('--iso', type=Path, required=True)
    args = parser.parse_args()
    def interrupted(signum, _frame):
        raise InterruptedError(f'signal {signum}')
    old_handlers = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        print(json.dumps(run_lab(args.vfkit, args.iso), sort_keys=True))
    except (OSError, ValueError, subprocess.SubprocessError, zlib.error, EOFError, IndexError) as error:
        print(json.dumps({'status': 'failed', 'scope': 'local_vm_boot_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in old_handlers.items():
            signal.signal(sig, handler)


if __name__ == '__main__':
    main()
