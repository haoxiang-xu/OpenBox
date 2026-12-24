"""Runtime identity and dispatch evidence (plan O1, O2, O6-O8) on the pinned
native engines, with the scripted loopback-only model; no vendor credentials.

  python3 -B runtime_identity_acp_offline.py <openbox-host binary>

Inputs come from OPENBOX_TEST_ASSETS / OPENBOX_TEST_NODE exactly as in CI.
O1 here is the startup gate (the shared process is checked before the Host
serves anything); the per-run refusal record is covered by the Host's fixture
tests. O7 kills the Host right after the start ACK, which is the closest an
external test can get to "between spawn and verification".
"""
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

REPO = Path(__file__).resolve().parents[3]
ASSETS = Path(os.environ.get('OPENBOX_TEST_ASSETS', '/private/tmp/openbox-c2-artifacts'))
NODE = Path(os.environ.get('OPENBOX_TEST_NODE', '/Users/red/.nvm/versions/node/v24.18.0/bin/node'))
BINARY = Path(sys.argv[1]).resolve()
OPEN = build_opener(ProxyHandler({}))
TEXT = 'Run the offline deterministic test tool.'
RUNTIME = 'openbox.offline.runtime-request.v1'
PINS = {
    'claude': {'adapter': 'bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9',
               'cli': '4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7'},
    'codex': {'adapter': 'df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827',
              'cli': 'f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6',
              'runtime': 'ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a'},
}


def model_for(engine, root):
    path = REPO / 'apps/openbox-offline-fixture' / f'{engine}_acp.py'
    spec = importlib.util.spec_from_file_location(engine + '_model_fixture', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    fixture = root / 'fixture'
    fixture.mkdir(mode=0o700)
    assets = ASSETS / 'claude-v0.113.0' if engine == 'claude' else ASSETS
    model, _, _ = module.create(fixture, assets, 'mcp__pupu_callable__sha256_bytes', tool_contract='host_mcp')
    model.requests = []
    threading.Thread(target=model.serve_forever, daemon=True).start()
    return model


class Host:
    def __init__(self, engine, state, model, assets=ASSETS, env=None):
        self.proc = subprocess.Popen(
            [str(BINARY), '--offline-pupu-chat-acp', engine, str(state), str(assets),
             str(NODE) if engine == 'codex' else '-', str(model.server_port)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            start_new_session=True, env=env)
        line = self.proc.stdout.readline()
        self.boot = json.loads(line) if line else None

    def call(self, path, body, token=None):
        request = Request(self.boot['endpoint'] + path, data=json.dumps(body).encode(), method='POST',
                          headers={'Authorization': 'Bearer ' + (token or self.boot['token']),
                                   'Content-Type': 'application/json'})
        try:
            with OPEN.open(request, timeout=15) as response:
                return response.status, json.load(response)
        except HTTPError as error:
            return error.code, error.read().decode(errors='replace')[:300]

    def ok(self, path, body):
        status, answer = self.call(path, body)
        assert status == 200, (path, status, answer)
        return answer

    def runtime(self, chat, rid):
        return self.ok('/v1/offline/runtime', {'schema': RUNTIME, 'chat_id': chat, 'run_id': rid})

    def stop(self, sig=signal.SIGTERM):
        if self.proc.poll() is None:
            os.killpg(self.proc.pid, sig)
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait(timeout=5)


def wait(predicate, what, seconds=45):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.05)
    raise TimeoutError(what)


def finished(host, chat, rid):
    def done():
        snapshot = host.ok('/v1/offline/poll', {'chat_id': chat, 'run_id': rid})
        return snapshot if snapshot['state'] in ('completed', 'failed', 'unknown') else None
    snapshot = wait(done, f'{chat}/{rid} did not finish')
    assert snapshot['state'] == 'completed', snapshot
    return snapshot


def component_digests(answer):
    return {c['role']: c['sha256'] for c in answer['identity']['components']}


def o1_startup_gate(engine, root, model):
    """One byte of the adapter differs: the Host never serves, 0 model calls."""
    assets = root / 'o1-assets'
    assets.mkdir()
    for child in ASSETS.iterdir():
        if child.name.startswith(('claude-v', 'codex-v', 'codex-acp-v')):
            subprocess.run(['cp', '-cR', str(child), str(assets / child.name)], check=True)
    adapter = assets / ('claude-v0.113.0/claude-agent-acp' if engine == 'claude'
                        else 'codex-acp-v2.12.1/dist/index.js')
    adapter.chmod(0o700)
    with open(adapter, 'r+b') as f:
        f.seek(-1, os.SEEK_END)
        last = f.read(1)
        f.seek(-1, os.SEEK_END)
        f.write(bytes([last[0] ^ 1]))
    state = root / 'o1-state'
    state.mkdir(mode=0o700)
    before = len(model.requests)
    host = Host(engine, state, model, assets=assets)
    try:
        assert host.boot is None, host.boot
        host.proc.wait(timeout=30)
        stderr = host.proc.stderr.read()
        assert 'OPENBOX_RUNTIME_IDENTITY_MISMATCH:adapter' in stderr, stderr[:500]
        assert len(model.requests) == before
    finally:
        host.stop()
    return {'case': 'O1-startup', 'refused': 'OPENBOX_RUNTIME_IDENTITY_MISMATCH:adapter', 'model_requests': 0}


def o2_path_override(engine, root, model):
    """Decoys first on PATH and override variables set: the pinned files run."""
    decoys = root / 'decoys'
    decoys.mkdir()
    marker = root / 'decoy-ran'
    for name in ('claude', 'codex', 'claude-agent-acp', 'codex-acp', 'node'):
        path = decoys / name
        path.write_text(f'#!/bin/sh\necho "$0" >> "{marker}"\nexit 97\n')
        path.chmod(0o755)
    env = dict(os.environ, PATH=f'{decoys}:{os.environ.get("PATH", "/usr/bin:/bin")}',
               CODEX_PATH=str(decoys / 'codex'), CLAUDE_CODE_EXECUTABLE=str(decoys / 'claude'),
               CLAUDE_CODE_ACP_EXECUTABLE=str(decoys / 'claude-agent-acp'), NODE=str(decoys / 'node'))
    state = root / 'o2-state'
    state.mkdir(mode=0o700)
    host = Host(engine, state, model, env=env)
    try:
        assert host.boot, host.proc.stderr.read()[:500]
        chat, rid = 'o2-chat', '2' * 32
        host.ok('/v1/offline/start', {'chat_id': chat, 'run_id': rid, 'text': TEXT})
        finished(host, chat, rid)
        answer = host.runtime(chat, rid)
        assert answer['identity']['status'] == 'verified', answer
        digests = component_digests(answer)
        for role, pin in PINS[engine].items():
            assert digests.get(role) == pin, (role, digests)
        assert not marker.exists(), marker.read_text()
    finally:
        host.stop()
    return {'case': 'O2', 'identity': 'verified', 'pinned_digests': 'match', 'decoys_ran': False}


def user_turns(request):
    """User messages in a model request that carry this test's prompt."""
    items = request.get('input', request.get('messages', []))
    return sum(1 for item in items if isinstance(item, dict) and item.get('role') == 'user'
               and TEXT in json.dumps(item.get('content')))


def redispatched(engine, requests, thread_id):
    """Model requests that show the run's prompt was sent again.

    The fixture model is shared by every chat and every request kind. Codex
    tags each turn request with its conversation (prompt_cache_key) and sends
    its approval classifier (codex_output_schema) as a separate request with
    its own key. A classifier request is not a dispatch: it reviews an action
    a turn request already planned. A turn request of the same conversation
    with the prompt once is the original run's own late traffic. Anything else
    after the snapshot (the prompt sent twice, another conversation, an
    untagged turn) counts as dispatched again. Claude requests carry no such
    tag, so every Claude request counts.
    """
    if engine != 'codex':
        return list(requests)
    again = []
    for request in requests:
        if request.get('text', {}).get('format', {}).get('name') == 'codex_output_schema':
            continue
        if request.get('prompt_cache_key') == thread_id and user_turns(request) == 1:
            continue
        again.append(request)
    return again


def check_redispatched():
    """Counterexamples: what the O6 classification must still catch."""
    def turn(key, n):
        return {'prompt_cache_key': key, 'input': [{'role': 'user', 'content': [
            {'type': 'input_text', 'text': TEXT}]}] * n}
    classifier = {'prompt_cache_key': 'guardian', 'text': {'format': {'name': 'codex_output_schema'}},
                  'input': [{'role': 'user', 'content': [{'type': 'input_text', 'text': TEXT}]}]}
    assert redispatched('codex', [turn('t', 1), classifier], 't') == []
    assert redispatched('codex', [turn('t', 2)], 't'), 'same conversation, prompt sent twice'
    assert redispatched('codex', [turn('other', 1)], 't'), 'another conversation'
    assert redispatched('codex', [turn(None, 1)], 't'), 'untagged turn'
    assert redispatched('codex', [turn('t', 1)], None), 'no thread to match'
    assert redispatched('claude', [classifier], 't'), 'every Claude request counts'


def o6_to_o8(engine, root, model):
    state = root / 'state'
    state.mkdir(mode=0o700)
    host = Host(engine, state, model)
    results = []
    try:
        assert host.boot, host.proc.stderr.read()[:500]
        # Reference poll shape from an ordinary run.
        host.ok('/v1/offline/start', {'chat_id': 'ref', 'run_id': '1' * 32, 'text': TEXT})
        finished_ref = finished(host, 'ref', '1' * 32)

        check_redispatched()
        # O6: the client goes away after the ACK and only comes back by ID.
        chat, rid = 'o6-chat', '6' * 32
        body = {'chat_id': chat, 'run_id': rid, 'text': TEXT}
        host.ok('/v1/offline/start', body)
        answer = wait(lambda: (lambda a: a if a['dispatch']['status'] == 'observed' else None)(
            host.runtime(chat, rid)), 'O6 dispatch not observed')
        assert answer['identity']['status'] == 'verified', answer
        assert answer['identity']['host']['contract'] == 'openbox.offline.capabilities.v1'
        snapshot = finished(host, chat, rid)
        assert set(snapshot) == set(finished_ref), (sorted(snapshot), sorted(finished_ref))
        calls = len(model.requests)
        assert host.ok('/v1/offline/start', body)['run_id'] == rid
        time.sleep(2)
        later = model.requests[calls:]
        again = redispatched(engine, later, snapshot.get('thread_id'))
        assert not again, ('retry dispatched again', [
            {'prompt_cache_key': r.get('prompt_cache_key'), 'user_turns': user_turns(r),
             'classifier': r.get('text', {}).get('format', {}).get('name')} for r in again])
        results.append({'case': 'O6', 'identity': 'verified', 'dispatch': 'observed',
                        'poll_shape': 'unchanged', 'retry_model_requests': 0,
                        'excluded_late_requests': len(later) - len(again)})

        # O8: unknown run, foreign chat, bad bearer, extra field, bad schema.
        assert host.runtime(chat, '9' * 32)['record'] == 'not_found'
        foreign = host.runtime('someone-else', rid)
        assert foreign['record'] == 'not_found' and 'identity' not in foreign, foreign
        request = {'schema': RUNTIME, 'chat_id': chat, 'run_id': rid}
        assert host.call('/v1/offline/runtime', request, token='0' * 64)[0] == 401
        extra = host.call('/v1/offline/runtime', {**request, 'extra': 1})
        bad_schema = host.call('/v1/offline/runtime', {**request, 'schema': 'openbox.offline.runtime-request.v2'})
        assert bad_schema[0] == 400, bad_schema
        # axum 0.8 Json rejection: an unknown field fails deserialization, 422.
        assert extra[0] == 422, extra
        results.append({'case': 'O8', 'unknown': 'not_found', 'foreign_chat': 'not_found',
                        'bad_bearer': 401, 'extra_field': 422, 'bad_schema': 400})

        # O7: the Host dies right after the ACK; the record decides.
        chat, rid = 'o7-chat', '7' * 32
        body = {'chat_id': chat, 'run_id': rid, 'text': TEXT}
        host.ok('/v1/offline/start', body)
        host.stop(signal.SIGKILL)
        time.sleep(3)  # let an orphaned adapter's in-flight call settle
        killed_at = len(model.requests)
        host = Host(engine, state, model)
        assert host.boot, host.proc.stderr.read()[:500]
        answer = host.runtime(chat, rid)
        if answer['record'] == 'found':
            assert answer['identity']['status'] in ('verified', 'unconfirmed'), answer
            assert answer['dispatch']['status'] in ('unknown', 'observed', 'none'), answer
        status, retried = host.call('/v1/offline/start', body)
        time.sleep(2)
        assert len(model.requests) == killed_at, 'retry after restart dispatched again'
        results.append({'case': 'O7', 'record': answer['record'],
                        'identity': answer.get('identity', {}).get('status'),
                        'dispatch': answer.get('dispatch', {}).get('status'),
                        'retry_http': status, 'retry_model_requests': 0})
    finally:
        host.stop()
    return results


def run(engine):
    with tempfile.TemporaryDirectory(prefix='runtime-identity-') as temp:
        root = Path(temp)
        model = model_for(engine, root)
        try:
            return {'engine': engine, 'cases': [o1_startup_gate(engine, root, model),
                                                o2_path_override(engine, root, model),
                                                *o6_to_o8(engine, root, model)]}
        finally:
            model.shutdown()
            model.server_close()


failed = False
for engine in ('claude', 'codex'):
    try:
        print(json.dumps(run(engine)), flush=True)
    except Exception as error:
        failed = True
        print(json.dumps({'engine': engine, 'error': repr(error)[:500]}), flush=True)
if failed:
    sys.exit(1)
