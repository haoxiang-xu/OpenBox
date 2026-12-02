#!/usr/bin/env python3
"""Local macOS arm64 lab: fixed Linux guests, ACP initialize and session/new only.

Assets (regular files, no symlinks) under --assets:
  claude/claude-agent-acp, claude/claude; codex/codex, codex/bun, codex/index.js;
  lib/libgcc_s.so.1, lib/libstdc++.so.6.0.34; jq.
For each invocation only the chosen engine and the common files are required.
No downloads, network device, mounts, login, prompts, tools, MCP or provider calls.
The Bun-backed Codex combination is an exploratory Linux slice, not supported distribution.

Pinned upstream sources (archives must be verified before constructing the snapshot):
  https://github.com/agentclientprotocol/claude-agent-acp/releases/tag/v0.113.0
  https://github.com/openai/codex/releases/tag/rust-v0.172.0
  https://github.com/agentclientprotocol/codex-acp/tree/v2.12.1
  https://github.com/oven-sh/bun/releases/tag/bun-v1.3.14
  https://github.com/jqlang/jq/releases/tag/jq-1.8.1
  Alpine v3.23 signed aarch64 index and signed libgcc/libstdc++ 15.2.0-r2.
The map below pins extracted bytes independently; it does not establish redistribution rights.
"""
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
import time
import zlib

import lab

COMMON = {
    'lib/libgcc_s.so.1': (133008, 'fd240181fecbb70409aa70ccb76671a96ac22be540e6398fe66d6800a16b2b18'),
    'lib/libstdc++.so.6.0.34': (2820600, 'bafcd4d332533ba4b30d09e8e59fd305818abb633742f68151a1efcdc24be213'),
    'jq': (1797872, '6bc62f25981328edd3cfcfe6fe51b073f2d7e7710d7ef7fcdac28d4e384fc3d4'),
}
ENGINES = {
    'claude': {
        'files': {'claude/claude-agent-acp': (105127128, 'c8fc9c46ab100d1d0a9bca9fc6e9b331a36eee6e29d969f609ac6a1a94a64d6d'),
                  'claude/claude': (380261080, '36bd0de0054eb2deff83d62b883e342a443aa3a82d030ec80dc7f9554df2a8d1')},
        'name': '@agentclientprotocol/claude-agent-acp', 'version': '0.113.0', 'expected': 'SessionOpened',
    },
    'codex': {
        'files': {'codex/codex': (314123416, '28c24ad7fb3bf29c95cd66a12e72d2219f06170efefae8b02002ceb50e2866b9'),
                  'codex/bun': (87410208, '16ffe0b455768ddb0ccc61869624a43c4b9638d4112eb65afe309ca3b9205b2d'),
                  'codex/index.js': (2295208, 'df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827')},
        'name': '@agentclientprotocol/codex-acp', 'version': '2.12.1', 'expected': 'AuthRequired',
    },
}


def guest_probe(engine):
    spec = ENGINES[engine]
    command = '/engine/claude-agent-acp' if engine == 'claude' else '/engine/bun --no-env-file /engine/index.js'
    env = 'CLAUDE_CONFIG_DIR=/home/claude' if engine == 'claude' else 'CODEX_HOME=/home/codex CODEX_PATH=/engine/codex'
    child = '/engine/claude' if engine == 'claude' else '/engine/codex'
    return f'''#!/usr/bin/sh
export HOME=/home XDG_CONFIG_HOME=/home/config XDG_CACHE_HOME=/home/cache {env} PATH=/usr/bin
ulimit -f 4096
/usr/bin/busybox mkfifo /input
exec 3<>/input
{command} </input >/adapter.out 2>/adapter.err &
pid=$!
wait_line() {{
  desired="$1"; n=0
  while [ "$n" -lt 20 ]; do
    bytes=$(/usr/bin/busybox wc -c </adapter.out)
    if [ "$bytes" -gt 1048576 ]; then return 4; fi
    lines=$(/usr/bin/busybox wc -l </adapter.out)
    if [ "$lines" -ge "$desired" ]; then /usr/bin/busybox sed -n "${{desired}}p" /adapter.out; return 0; fi
    if ! /usr/bin/busybox kill -0 "$pid" 2>/dev/null; then return 2; fi
    /usr/bin/busybox sleep 1; n=$((n+1))
  done
  return 3
}}
printf '%s\\n' '{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":1,"clientCapabilities":{{}}}}}}' >&3
line=$(wait_line 1); status=$?
if [ "$status" != 0 ]; then echo INITIALIZE=Unavailable; exit "$status"; fi
printf '%s' "$line" | /usr/bin/jq -e '.id == 1 and .result.protocolVersion == 1 and (.result.agentInfo.name == "{spec['name']}") and (.result.agentInfo.version == "{spec['version']}")' >/dev/null || {{ echo INITIALIZE=Unexpected; exit 1; }}
echo INITIALIZE=OK
printf '%s\\n' '{{"jsonrpc":"2.0","id":2,"method":"session/new","params":{{"cwd":"/workspace","mcpServers":[]}}}}' >&3
/usr/bin/busybox sleep 1
if /usr/bin/busybox ps | /usr/bin/busybox grep -q '[ /]{child.lstrip('/')} '; then echo CHILD=observed; else echo CHILD=not_observed; fi
n=2; notifications=0
while [ "$n" -le 130 ]; do
  line=$(wait_line "$n"); status=$?
  if [ "$status" != 0 ]; then echo SESSION=Unavailable; exit "$status"; fi
  kind=$(printf '%s' "$line" | /usr/bin/jq -r 'if has("id") and .id == 2 and has("result") and (has("error")|not) and (.result.sessionId | type) == "string" and (.result.sessionId | length) > 0 then "SessionOpened" elif has("id") and .id == 2 and (has("result")|not) and .error.code == -32000 then "AuthRequired" elif (has("id")|not) and (.method | type) == "string" then "Notification" else "UnexpectedFrame" end')
  if [ "$kind" = Notification ]; then notifications=$((notifications+1)); n=$((n+1)); continue; fi
  printf 'SESSION=%s\\n' "$kind"
  printf 'NOTIFICATIONS=%s\\n' "$notifications"
  break
done
if [ "$n" -gt 130 ]; then echo SESSION=NotificationLimit; fi
/usr/bin/busybox kill "$pid" 2>/dev/null || :
'''.encode()


def guest_init(nonce, canary):
    return f'''#!/usr/bin/sh
/usr/bin/busybox mount -t proc proc /proc
/usr/bin/busybox mount -t sysfs sysfs /sys
/usr/bin/busybox mount -t devtmpfs devtmpfs /dev
printf 'OPENBOX_{nonce}_BEGIN\\n'
printf 'INTERFACES='; /usr/bin/busybox ls -1 /sys/class/net
printf 'CANARY='; if [ -e {shlex.quote(str(canary))} ]; then echo present; else echo absent; fi
/usr/bin/busybox timeout -s KILL 45 /usr/bin/sh /probe
printf 'PROBE_EXIT=%s\\n' "$?"
printf 'OPENBOX_{nonce}_END\\n'
/usr/bin/busybox poweroff -f
'''.encode()


def parse_witness(data, nonce, expected):
    if len(data) > 1048576:
        raise ValueError('serial output exceeds limit')
    text = re.sub(r'\x1b\[[0-9;]*m', '', data.decode('utf-8', 'replace')).replace('\r', '')
    start, end = f'OPENBOX_{nonce}_BEGIN\n', f'OPENBOX_{nonce}_END\n'
    if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
        raise ValueError('missing, duplicate or unordered witness')
    lines = text[text.index(start) + len(start):text.index(end)].splitlines()
    # Kernel diagnostics can be interleaved on the serial console; no other lines are ignored.
    lines = [line for line in lines if not re.match(r'^\[\s*\d+(?:\.\d+)?\]', line)]
    if (len(lines) != 7 or lines[:5] != ['INTERFACES=lo', 'CANARY=absent', 'INITIALIZE=OK', 'CHILD=observed', f'SESSION={expected}']
            or not re.fullmatch(r'NOTIFICATIONS=(?:0|[1-9][0-9]{0,2})', lines[5])
            or int(lines[5].split('=', 1)[1]) > 129 or lines[6] != 'PROBE_EXIT=0'):
        raise ValueError('guest readiness witness mismatch')
    return {'initialize': 'OK', 'session': expected, 'child': 'observed', 'interfaces': ['lo'], 'host_canary': 'absent'}



def check_asset(root, name, expected):
    path = root
    for part in Path(name).parts:
        path = path / part
        if path.is_symlink(): raise ValueError('asset symlink rejected')
    lab.check_file(path, expected)


def stage_guest(scratch, iso, assets, selected, probe, init):
    members = lab.iso_members(iso, scratch)
    d = zlib.decompressobj(31)
    kernel = d.decompress(members['boot/vmlinuz-virt'][51832:]) + d.flush()
    if not d.eof or kernel[56:60] != b'ARMd': raise ValueError('invalid kernel')
    lab.check_bytes(kernel, lab.IMAGE)
    guest_files = lab.selected_newc(gzip.decompress(members['boot/initramfs-virt']))
    dirs = [(name, stat.S_IFDIR | 0o755, b'') for name in ('usr', 'usr/bin', 'usr/lib', 'proc', 'sys', 'dev', 'engine', 'home', 'home/config', 'home/cache', 'home/claude', 'home/codex', 'workspace')]
    entries = dirs + [('lib', stat.S_IFLNK | 0o777, b'usr/lib'), ('usr/bin/sh', stat.S_IFLNK | 0o777, b'busybox'), ('usr/lib/libstdc++.so.6', stat.S_IFLNK | 0o777, b'libstdc++.so.6.0.34')]
    entries += [(name, stat.S_IFREG | 0o755, content) for name, content in guest_files.items()]
    dests = {'jq': 'usr/bin/jq', 'lib/libgcc_s.so.1': 'usr/lib/libgcc_s.so.1', 'lib/libstdc++.so.6.0.34': 'usr/lib/libstdc++.so.6.0.34'}
    for name, expected in selected.items():
        content = (assets / name).read_bytes()
        lab.check_bytes(content, expected)
        entries.append((dests.get(name, 'engine/' + Path(name).name), stat.S_IFREG | 0o755, content))
    entries += [('probe', stat.S_IFREG | 0o755, probe), ('init', stat.S_IFREG | 0o755, init)]
    kernel_path, initrd = scratch / 'Image', scratch / 'initramfs.gz'
    kernel_path.write_bytes(kernel); initrd.write_bytes(lab.newc(entries))
    initrd_hash = hashlib.sha256(initrd.read_bytes()).hexdigest()
    return kernel_path, initrd, initrd_hash


def run_readiness(vfkit, iso, assets, engine):
    assets = Path(assets)
    if not assets.is_absolute() or not assets.is_dir() or assets.is_symlink():
        raise ValueError('assets must be an absolute non-symlink directory')
    spec = ENGINES[engine]
    lab.check_file(vfkit, lab.VFKIT); lab.check_file(iso, lab.ISO)
    selected = {**COMMON, **spec['files']}
    for name, expected in selected.items():
        check_asset(assets, name, expected)
    with tempfile.TemporaryDirectory(prefix='openbox-engine-readiness-', dir='/private/tmp') as directory:
        scratch = Path(directory); nonce = secrets.token_hex(12)
        canary = scratch / f'host-only-{nonce}'; canary.write_text(nonce)
        kernel_path, initrd, initrd_hash = stage_guest(scratch, iso, assets, selected, guest_probe(engine), guest_init(nonce, canary))
        serial = scratch / 'serial.log'
        cmd = [str(vfkit), '--cpus', '2', '--memory', '2048', '--bootloader', f'linux,kernel={kernel_path},initrd={initrd},cmdline=console=hvc0', '--device', f'virtio-serial,logFilePath={serial}']
        # Block catchable termination until the child PID is owned by this scope.
        previous_mask = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT, signal.SIGTERM})
        try:
            proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True, env={'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin'})
            try:
                signal.pthread_sigmask(signal.SIG_SETMASK, previous_mask)
                status = proc.wait(timeout=70)
            except BaseException:
                try: os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                proc.wait(timeout=5)
                raise
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, previous_mask)
        deadline = time.monotonic() + 3
        while True:
            try: os.killpg(proc.pid, 0)
            except ProcessLookupError: break
            if time.monotonic() >= deadline: raise ValueError('VM process group remains')
            time.sleep(0.05)
        if status != 0 or not canary.is_file() or not serial.is_file() or serial.stat().st_size > 1048576:
            raise ValueError('VM exit or witness unavailable')
        witness = parse_witness(serial.read_bytes(), nonce, spec['expected'])
        return {'status': 'passed', 'scope': 'linux_arm64_musl_offline_initialize_session_new_only', 'engine': engine,
                'runtime': 'bun_1.3.14_exploratory' if engine == 'codex' else 'upstream_standalone',
                'assets': {name: value[1] for name, value in selected.items()}, 'vfkit_sha256': lab.VFKIT[1],
                'iso_sha256': lab.ISO[1], 'kernel_sha256': lab.IMAGE[1], 'initrd_sha256': initrd_hash,
                'network_device': 'none', 'shared_directory': 'none', 'rest': 'disabled', 'process': 'exited_and_reaped', 'guest': witness}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vfkit', type=Path, required=True); parser.add_argument('--iso', type=Path, required=True)
    parser.add_argument('--assets', type=Path, required=True); parser.add_argument('--engine', choices=ENGINES, required=True)
    args = parser.parse_args()
    def interrupted(signum, _frame):
        for sig in (signal.SIGINT, signal.SIGTERM): signal.signal(sig, signal.SIG_IGN)
        raise InterruptedError(f'signal {signum}')
    old_handlers = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        print(json.dumps(run_readiness(args.vfkit, args.iso, args.assets, args.engine), sort_keys=True))
    except (OSError, ValueError, subprocess.SubprocessError, zlib.error, EOFError, IndexError) as error:
        print(json.dumps({'status': 'failed', 'scope': 'offline_readiness', 'reason': type(error).__name__})); raise SystemExit(1)
    finally:
        for sig, handler in old_handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__': main()
