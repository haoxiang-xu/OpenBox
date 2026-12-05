#!/usr/bin/env python3
"""Build the Host from the checked-out commit, run every check, and write an
evidence bundle that names exactly that commit.

Usage: run_host_evidence.py <out-dir>

Environment:
  OPENBOX_TEST_ASSETS   staged pinned native closure (stage_host_assets.py)
  OPENBOX_TEST_NODE     pinned Node used by the Codex adapter
  OPENBOX_REPEAT        stress mode: repeat the Host unit tests and matching offline tests N times (default 1)
  OPENBOX_REPEAT_MATCH  regex; only offline tests whose name matches are repeated (default: all)
  OPENBOX_ARTIFACT      artifact name, recorded in the manifest
  OPENBOX_HEAD_SHA      commit the evidence is for; must equal HEAD

MANIFEST.json is written with status "incomplete" before anything runs and
rewritten at the end, so a cancelled or timed-out run never leaves a bundle
that looks complete. Every step runs even if an earlier one failed (offline tests need the release
binary, so they are recorded as NOT_RUN if the build failed). The exit code is
non-zero if any step failed. The bundle is <out-dir>/MANIFEST.json, the
release binary, and one raw log per step.
"""
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
TESTS = ROOT / 'apps/openbox-host/tests'
OFFLINE_TIMEOUT = 900
# The exact set of offline tests CI must run. Discovery must match it, so a
# deleted, renamed or newly added test cannot change coverage silently.
EXPECTED_LIST = Path(__file__).resolve().parent / 'host-offline-tests.txt'
# *_offline.py files that cannot run on a hosted runner, with the reason.
# Every other *_offline.py under apps/openbox-host/tests runs automatically,
# so a new offline test is covered without editing CI.
EXCLUDED = {
    'engine_control_offline.py': 'needs a local vfkit VM, ISO and VM assets (--vfkit/--iso)',
}
SOURCE_PREFIXES = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
                   'apps/openbox-host/', 'apps/openbox-offline-fixture/', '.github/')


def sha256(path):
    h = hashlib.sha256()
    with Path(path).open('rb') as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def out(cmd):
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True).stdout.strip()


def run(name, cmd, logs, timeout=None, env=None):
    """Run cmd in its own process group, log combined output, never raise."""
    log = logs / f'{name}.log'
    start = time.monotonic()
    with log.open('w') as f:
        f.write('$ ' + ' '.join(map(str, cmd)) + '\n')
        f.flush()
        proc = subprocess.Popen(cmd, cwd=ROOT, stdout=f, stderr=subprocess.STDOUT,
                                stdin=subprocess.DEVNULL, start_new_session=True, env=env)
        try:
            code = proc.wait(timeout=timeout)
            status = 'PASS' if code == 0 else 'FAIL'
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
            code, status = None, 'TIMEOUT'
            f.write(f'\n[ci] killed after {timeout}s\n')
    # Anything the step left behind in its process group is a leak worth seeing.
    try:
        os.killpg(proc.pid, 0)
        os.killpg(proc.pid, signal.SIGKILL)
        leaked = True
    except ProcessLookupError:
        leaked = False
    seconds = round(time.monotonic() - start, 1)
    print(f'{status:8} {seconds:7.1f}s  {name}', flush=True)
    if status != 'PASS':
        # Put the tail in the job log too, so a failure is readable without
        # downloading the artifact.
        tail = log.read_text(errors='replace').splitlines()[-60:]
        print(f'::group::{name} (last {len(tail)} lines)', *tail, '::endgroup::', sep='\n', flush=True)
    result = {'name': name, 'status': status, 'exit': code, 'seconds': seconds,
              'log': f'logs/{log.name}', 'command': [str(c) for c in cmd]}
    if leaked:
        result['leaked_process_group'] = True
    return result


def write_manifest(dest, data):
    # Atomic: a kill mid-write never leaves a truncated MANIFEST.json.
    tmp = dest / 'MANIFEST.json.tmp'
    tmp.write_text(json.dumps(data, indent=1) + '\n')
    tmp.replace(dest / 'MANIFEST.json')


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    dest = Path(sys.argv[1]).resolve()
    logs = dest / 'logs'
    logs.mkdir(parents=True, exist_ok=False)
    repeat = max(1, int(os.environ.get('OPENBOX_REPEAT', '1')))
    repeat_match = re.compile(os.environ.get('OPENBOX_REPEAT_MATCH') or '.')
    assets = Path(os.environ['OPENBOX_TEST_ASSETS']).resolve()
    node = Path(os.environ['OPENBOX_TEST_NODE']).resolve()

    head = out(['git', 'rev-parse', 'HEAD'])
    write_manifest(dest, {
        'schema': 'openbox.host-evidence.v1', 'status': 'incomplete',
        'source': {'commit': head}, 'artifact': os.environ.get('OPENBOX_ARTIFACT'),
        'note': 'run did not finish (cancelled, timed out or crashed); do not use as evidence',
    })
    expected = os.environ.get('OPENBOX_HEAD_SHA')
    if expected and expected != head:
        raise SystemExit(f'checked-out HEAD {head} is not the commit under test {expected}')
    dirty = out(['git', 'status', '--porcelain', '--untracked-files=no'])

    results = []
    cargo = [
        ('fmt', ['cargo', 'fmt', '--all', '--check']),
        ('clippy', ['cargo', 'clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings']),
        ('cargo-test', ['cargo', 'test', '--workspace', '--locked']),
    ]
    for name, cmd in cargo:
        results.append(run(name, cmd, logs))
    for i in range(2, repeat + 1):
        results.append(run(f'cargo-test-host.repeat{i}', ['cargo', 'test', '-p', 'openbox-host', '--locked'], logs))

    build = run('build-release', ['cargo', 'build', '-p', 'openbox-host', '--release', '--locked'], logs)
    results.append(build)
    built = ROOT / 'target/release/openbox-host'
    binary = None
    if build['status'] == 'PASS' and built.is_file():
        binary = dest / 'openbox-host'
        shutil.copy2(built, binary)

    env = dict(os.environ, OPENBOX_TEST_ASSETS=str(assets), OPENBOX_TEST_NODE=str(node),
               PYTHONDONTWRITEBYTECODE='1')
    offline = sorted(p for p in TESTS.glob('*_offline.py') if p.name not in EXCLUDED)
    not_run = [{'name': n, 'reason': r} for n, r in EXCLUDED.items() if (TESTS / n).exists()]
    listed = {l.strip() for l in EXPECTED_LIST.read_text().splitlines()
              if l.strip() and not l.lstrip().startswith('#')}
    found = {p.name for p in offline}
    if listed != found:
        results.append({'name': 'offline-discovery', 'status': 'FAIL',
                        'reason': f'missing: {sorted(listed - found)}; not in {EXPECTED_LIST.name}: {sorted(found - listed)}'})
        print(f'FAIL     offline-discovery: {results[-1]["reason"]}', flush=True)
    for test in offline:
        runs = repeat if repeat_match.search(test.stem) else 1
        for i in range(1, runs + 1):
            name = test.stem + (f'.repeat{i}' if runs > 1 else '')
            if binary is None:
                results.append({'name': name, 'status': 'NOT_RUN', 'reason': 'release build failed'})
                continue
            # The tests start the Host from the bundle copy, so the binary
            # recorded below is the binary that was exercised.
            results.append(run(name, [sys.executable, '-B', str(test), str(binary)], logs,
                               timeout=OFFLINE_TIMEOUT, env=env))

    tracked = out(['git', 'ls-files']).splitlines()
    files = {p: sha256(ROOT / p) for p in tracked
             if p.startswith(SOURCE_PREFIXES) and (ROOT / p).is_file()}
    pinned = {}
    for p in sorted(assets.rglob('*')):
        if p.is_file():
            pinned[str(p.relative_to(assets))] = sha256(p)

    server = os.environ.get('GITHUB_SERVER_URL', 'https://github.com')
    repo = os.environ.get('GITHUB_REPOSITORY', '')
    run_id = os.environ.get('GITHUB_RUN_ID')
    failed = [r for r in results if r['status'] != 'PASS']
    # Cases a test itself reports as NOT_RUN while still exiting 0.
    inner_not_run = []
    for r in results:
        if r['status'] == 'PASS' and r.get('log', '').startswith('logs/') and '_offline' in r['name']:
            for line in (dest / r['log']).read_text(errors='replace').splitlines():
                if 'NOT_RUN' in line and not line.startswith('$ '):
                    inner_not_run.append({'name': r['name'], 'line': line.strip()[:300]})
    manifest = {
        'schema': 'openbox.host-evidence.v1',
        'status': 'failed' if failed else 'passed',
        'artifact': os.environ.get('OPENBOX_ARTIFACT'),
        'source': {
            'repository': repo,
            'commit': head,
            'tree_clean': dirty == '',
            'ref': os.environ.get('OPENBOX_HEAD_REF') or out(['git', 'rev-parse', '--abbrev-ref', 'HEAD']),
            'pull_request': os.environ.get('OPENBOX_PR_NUMBER') or None,
            'base_ref': os.environ.get('GITHUB_BASE_REF') or None,
            'base_sha': os.environ.get('OPENBOX_BASE_SHA') or None,
            'files_sha256': files,
        },
        'ci': {
            'run_url': f'{server}/{repo}/actions/runs/{run_id}' if run_id else None,
            'run_attempt': os.environ.get('GITHUB_RUN_ATTEMPT'),
            'event': os.environ.get('GITHUB_EVENT_NAME'),
            'runner_image': os.environ.get('ImageOS'),
            'runner_image_version': os.environ.get('ImageVersion'),
            'repeat': repeat,
            'repeat_match': repeat_match.pattern,
        },
        'binary': {
            'path': 'openbox-host' if binary else None,
            'sha256': sha256(binary) if binary else None,
            'build': 'cargo build -p openbox-host --release --locked',
            'rustc': out(['rustc', '-V']),
            'cargo': out(['cargo', '-V']),
        },
        'platform': {
            'os': out(['sw_vers', '-productVersion']) if sys.platform == 'darwin' else platform.platform(),
            'build': out(['sw_vers', '-buildVersion']) if sys.platform == 'darwin' else None,
            'arch': platform.machine(),
            'python': platform.python_version(),
        },
        'pinned_native': {'sha256': pinned, 'node': str(node.relative_to(assets)) if node.is_relative_to(assets) else str(node)},
        'results': results,
        'not_run_inside_tests': inner_not_run,
        'not_run': not_run + [
            {'name': 'vendor model/auth', 'reason': 'CI has no credentials; tests use the loopback fixture model'},
        ],
    }
    write_manifest(dest, manifest)

    summary = os.environ.get('GITHUB_STEP_SUMMARY')
    if summary:
        with open(summary, 'a') as s:
            s.write(f'## Host evidence for `{head}`\n\n')
            s.write(f'- tree clean: {dirty == ""}\n')
            s.write(f'- binary SHA-256: `{manifest["binary"]["sha256"]}`\n')
            s.write(f'- {manifest["binary"]["rustc"]}; macOS {manifest["platform"]["os"]} {manifest["platform"]["arch"]}\n')
            s.write(f'- artifact: `{manifest["artifact"]}`\n\n')
            s.write('| step | status | seconds |\n|---|---|---|\n')
            for r in results:
                flag = ' (left processes behind)' if r.get('leaked_process_group') else ''
                why = f' ({r["reason"]})' if r.get('reason') else ''
                s.write(f'| {r["name"]} | {r["status"]}{flag}{why} | {r.get("seconds", "")} |\n')
            for n in not_run:
                s.write(f'| {n["name"]} | NOT_RUN ({n["reason"]}) | |\n')
            for n in inner_not_run:
                s.write(f'| {n["name"]} (inside test) | NOT_RUN: {n["line"][:120]} | |\n')
    print(f'\n{len(results) - len(failed)}/{len(results)} steps passed; manifest {dest / "MANIFEST.json"}')
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
