#!/usr/bin/env python3
"""Bounded passive VM fixture consumer; no model, persistent state, or retry."""
import argparse
import base64
import binascii
import json
from pathlib import Path
import re
import signal
import subprocess
import sys
import zlib

import readonly_block
from callable_contract import FIXTURE_DIGEST, MAX_BYTES

MAX_REQUEST = 6144


def parse_request(data):
    if len(data) > MAX_REQUEST:
        raise ValueError('request too large')
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result: raise ValueError('duplicate field')
            result[key] = value
        return result
    try:
        request = json.loads(data, object_pairs_hook=unique)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ValueError('invalid JSON') from error
    if not isinstance(request, dict) or set(request) != {'request_id', 'fixture_digest', 'input_base64'}:
        raise ValueError('invalid request fields')
    identifier = request['request_id']
    if not isinstance(identifier, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,64}', identifier):
        raise ValueError('invalid request ID')
    if request['fixture_digest'] != FIXTURE_DIGEST or not isinstance(request['input_base64'], str):
        raise ValueError('fixture or input invalid')
    try:
        content = base64.b64decode(request['input_base64'], validate=True)
    except (ValueError, binascii.Error) as error:
        raise ValueError('invalid base64') from error
    if len(content) > MAX_BYTES:
        raise ValueError('input too large')
    return identifier, content


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vfkit', type=Path, required=True)
    parser.add_argument('--iso', type=Path, required=True)
    args = parser.parse_args()
    def interrupted(signum, _frame): raise InterruptedError(f'signal {signum}')
    handlers = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        identifier, content = parse_request(sys.stdin.buffer.read(MAX_REQUEST + 1))
        report = readonly_block.run(args.vfkit, args.iso, callable_input=(identifier, content))
        print(json.dumps(report['callable'], sort_keys=True))
    except (OSError, ValueError, subprocess.SubprocessError, zlib.error, EOFError, IndexError) as error:
        print(json.dumps({'status': 'failed', 'scope': 'passive_callable_fixture_only', 'reason': type(error).__name__}))
        raise SystemExit(1)
    finally:
        for sig, handler in handlers.items(): signal.signal(sig, handler)


if __name__ == '__main__':
    main()
