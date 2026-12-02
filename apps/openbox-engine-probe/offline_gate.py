#!/usr/bin/env python3
"""Run the fixed, offline initialize-only checks against a staged closure."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

from stage_candidates import NODE_PATH


def run_probe(args, stdout, stderr, timeout=35, grace=30):
    """On timeout, allow the CLI to finish its owned process-group cleanup."""
    child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr)
    try:
        return child.wait(timeout=timeout)
    except BaseException:
        if child.poll() is None:
            try:
                child.terminate()
            except ProcessLookupError:
                pass
            try:
                child.wait(timeout=grace)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        raise


def gate(probe, root):
    probe, root = Path(probe), Path(root)
    if not probe.is_absolute() or not root.is_absolute():
        raise ValueError('absolute probe and staged root paths required')
    checks = [('codex', [str(root), str(root / NODE_PATH)]),
              ('claude', [str(root)]), ('codex-native', [str(root)])]
    results = []
    for engine, arguments in checks:
        with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
            try:
                returncode = run_probe([str(probe), engine, *arguments], stdout, stderr)
            except (OSError, subprocess.TimeoutExpired) as error:
                raise ValueError(f'{engine}: probe unavailable or timed out') from error
            if returncode or stdout.tell() > 1_048_576 or stderr.tell() > 1_048_576:
                raise ValueError(f'{engine}: probe failed or exceeded output limit')
            stdout.seek(0)
            try:
                report = json.load(stdout)
            except (ValueError, UnicodeDecodeError) as error:
                raise ValueError(f'{engine}: invalid probe result') from error
            if not isinstance(report, dict) or report.get('status') != 'initialized_offline' or report.get('engine') != engine:
                raise ValueError(f'{engine}: unexpected probe result')
            if engine != 'codex-native':
                identity = report.get('initialize', {})
                expected = ('@agentclientprotocol/codex-acp', '2.12.1') if engine == 'codex' else ('@agentclientprotocol/claude-agent-acp', '0.113.0')
                if not isinstance(identity, dict):
                    raise ValueError(f'{engine}: invalid ACP result')
                info = identity.get('agentInfo', {})
                if not isinstance(info, dict):
                    raise ValueError(f'{engine}: invalid ACP identity')
                if identity.get('protocolVersion') != 1 or (info.get('name'), info.get('version')) != expected:
                    raise ValueError(f'{engine}: unexpected ACP identity')
            results.append({'engine': engine, 'status': 'initialized_offline'})
    return {'status': 'passed', 'scope': 'offline_initialize_only', 'checks': results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--probe', type=Path, required=True)
    parser.add_argument('--staged-root', type=Path, required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(gate(args.probe, args.staged_root)))
    except ValueError as error:
        parser.exit(1, json.dumps({'status': 'failed', 'scope': 'offline_initialize_only', 'error': str(error)}) + '\n')


if __name__ == '__main__':
    main()
