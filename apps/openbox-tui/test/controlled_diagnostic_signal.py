"""Manual macOS acceptance: interrupt an identified, stopped diagnostic adapter."""
import argparse
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time


def processes():
    output = subprocess.check_output(['/bin/ps', '-axo', 'pid=,ppid=,pgid=,sess=,command='], text=True)
    rows = []
    for line in output.splitlines():
        parts = line.strip().split(None, 4)
        if len(parts) == 5:
            try:
                rows.append((*map(int, parts[:4]), parts[4]))
            except ValueError:
                pass
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', type=Path, required=True)
    parser.add_argument('--artifacts', type=Path, required=True)
    parser.add_argument('--node', type=Path, required=True)
    args = parser.parse_args()
    node = str(args.node.resolve(strict=True))
    native = str((args.artifacts / 'codex-v0.172.0/codex-aarch64-apple-darwin').resolve(strict=True))
    adapter = str((args.artifacts / 'codex-acp-v2.12.1/dist/index.js').resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix='openbox-signal-test-') as temp:
        env = os.environ.copy(); env['TMPDIR'] = temp
        host = subprocess.Popen([str(args.host.resolve(strict=True)), '--offline-engine-diagnostics', str(args.artifacts.resolve(strict=True)), node], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, start_new_session=True)
        group = None
        observations = set()
        try:
            deadline = time.monotonic() + 20
            while time.monotonic() < deadline and host.poll() is None:
                rows = processes()
                observations.update(str(r) for r in rows if r[1] == host.pid or (r[3] == host.pid and r[0] != host.pid))
                candidates = [r for r in rows if r[1] == host.pid and r[0] == r[2] and r[4].startswith(node + ' ') and adapter in r[4]]
                for parent in candidates:
                    try:
                        if os.getsid(parent[0]) != host.pid: continue
                        group = parent[2]
                        os.kill(parent[0], signal.SIGSTOP)
                        stopped = False
                        for _ in range(100):
                            status = subprocess.check_output(['/bin/ps', '-o', 'state=', '-p', str(parent[0])], text=True).strip()
                            if status.startswith('T'):
                                stopped = True; break
                            time.sleep(0.01)
                        if not stopped: raise AssertionError('adapter did not reach stopped state')
                        after_stop = processes()
                        children = [r for r in after_stop if r[1] == parent[0] and r[2] == group and r[4].startswith(native + ' ')]
                        print(f'identified stopped adapter pid={parent[0]} pgid={group}, native_children={[r[0] for r in children]}', flush=True)
                        os.kill(host.pid, signal.SIGTERM)
                        break
                    except ProcessLookupError:
                        group = None
                if group is not None: break
                time.sleep(0.02)
            if group is None: raise AssertionError(f'did not observe exact adapter and native child; observed={sorted(observations)!r}')
            deadline = time.monotonic() + 30
            while host.poll() is None and time.monotonic() < deadline:
                if any(r[1] == host.pid and 'claude-agent-acp' in r[4] for r in processes()):
                    raise AssertionError('observed second adapter start')
                time.sleep(0.05)
            if host.poll() is None: raise TimeoutError('host did not exit after TERM')
            out, err = host.communicate(timeout=1)
            if host.returncode != 0 or out:
                raise AssertionError(f'host exit={host.returncode}, bootstrap bytes={len(out)}, stderr={err!r}')
            try: os.killpg(group, 0)
            except ProcessLookupError: pass
            else: raise AssertionError('owned probe process group remains')
            if list(Path(temp).iterdir()): raise AssertionError('private TMPDIR not cleaned or another probe started')
            print(f'PASS: stopped adapter pgid={group}; TERM awaited cleanup, no bootstrap or private temp remnants')
        finally:
            if group is not None:
                try: os.killpg(group, signal.SIGKILL)
                except ProcessLookupError: pass
            if host.poll() is None:
                host.terminate()
                try: host.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    host.kill(); host.wait(timeout=5)


if __name__ == '__main__': main()
