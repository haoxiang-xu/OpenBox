"""Cold recovery acceptance matrix for completed generic tool sessions.

Real pinned Codex ACP 2.12.1 / Codex CLI 0.172.0 and Claude ACP 0.113.0 / Claude
CLI, the exact Host binary given on argv, isolated private state and a local
deterministic model fixture. No Unchain, PuPu Main, vendor service, account or
credential is involved; the tool executor is a stub driven through the Host
broker HTTP API. Scope limits are printed with the results.

Usage: generic_cold_recovery_matrix_offline.py <openbox-host> [codex|claude ...]
Exit code is non-zero if any case fails.
"""
import hashlib, importlib.util, re, json, os, signal, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parents[3]
ASSETS = Path(os.environ.get('OPENBOX_TEST_ASSETS', '/private/tmp/openbox-helper-qa-assets'))
NODE = Path(os.environ.get('OPENBOX_TEST_NODE', '/Users/red/.nvm/versions/node/v24.18.0/bin/node'))
HOST = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
ENGINES = sys.argv[2:] or ['codex', 'claude']
HTTP = build_opener(ProxyHandler({}))
RESTART = 'OPENBOX_TOOL_SESSION_RESTART_REQUIRED'
SCOPE = 'd' * 64


class Refused(Exception):
    def __init__(self, code, body):
        super().__init__(f'{code} {body}')
        self.code, self.body = code, body


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def skill_snapshot():
    body = 'Cold recovery skill marker body'
    rev = 'sha256:' + 'e' * 64
    return {'identity': {'source': 'skillpack', 'source_id': 'skillpack.cold', 'name': 'cold'},
            'inventory_revision': rev, 'skill_revision': rev, 'body_sha256': sha(body), 'body': body}


def binding(n, scope=SCOPE, schema='openbox.tools.binding.v2', description='local test'):
    b = {'schema': schema, 'binding_id': f'bind{n}', 'revision': 'a' * 64,
         'tools': [{'name': 'read_fixture', 'description': description,
                    'inputSchema': {'type': 'object'}, 'toolkit_id': 'fixture'}]}
    if scope is not None:
        b['scope_digest'] = scope
    return b


def listening_ports(pid):
    out = subprocess.run(['/usr/sbin/lsof', '-nP', '-a', '-p', str(pid), '-iTCP', '-sTCP:LISTEN', '-Fn'],
                         capture_output=True, text=True).stdout
    return sorted({int(line.rsplit(':', 1)[1]) for line in out.splitlines() if line.startswith('n')})


def refused_connection(port):
    with socket.socket() as s:
        s.settimeout(1)
        return s.connect_ex(('127.0.0.1', port)) != 0


def engine_processes():
    """PIDs of pinned adapter/CLI processes started from the test asset tree."""
    out = subprocess.run(['/bin/ps', '-axo', 'pid=,command='], capture_output=True, text=True).stdout
    return sorted(int(line.split(None, 1)[0]) for line in out.splitlines()
                  if str(ASSETS) in line and 'sandbox-exec' not in line and 'openbox-host' not in line)


class Harness:
    def __init__(self, engine, tmp):
        self.engine = engine
        self.root = Path(tmp)
        fixture = self.root / 'fixture'
        fixture.mkdir(mode=0o700)
        self.state = self.root / 'state'
        self.state.mkdir(mode=0o700)
        spec = importlib.util.spec_from_file_location(
            f'fixture_{engine}', ROOT / 'apps/openbox-offline-fixture' / f'{engine}_acp.py')
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        self.model, _, _ = mod.create(fixture, ASSETS / 'claude-v0.113.0' if engine == 'claude' else ASSETS,
                                      'mcp__pupu_tools__read_fixture', tool_contract='pupu_tools',
                                      tool_arguments={'text': 'abc'})
        self.model.requests = []
        threading.Thread(target=self.model.serve_forever, daemon=True).start()
        self.host = None
        self.boot = None
        self.forbidden = set()  # texts refused or stopped before dispatch
        self.stopped_turns = []  # (text, request index at Stop) of dispatched runs
        # Host opt-in flag for BC-044 (off by default). OPENBOX_COLD_RESUME_FLAG=0
        # omits it, for running these scripts against builds older than the flag.
        self.cold_resume = os.environ.get('OPENBOX_COLD_RESUME_FLAG', '1') != '0'

    def launch(self):
        self.host = subprocess.Popen(
            [str(HOST), '--offline-pupu-chat-acp', self.engine, str(self.state), str(ASSETS),
             str(NODE) if self.engine == 'codex' else '-', str(self.model.server_port)]
            + (['--pupu-tools-cold-resume'] if self.cold_resume else []),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
        line = self.host.stdout.readline()
        if not line:
            err = self.host.stderr.read()[:2000]
            self.host.wait(timeout=10)
            self.host = None
            raise RuntimeError('host startup failed: ' + err)
        self.boot = json.loads(line)
        return self.host.pid

    def stop(self):
        if not self.host:
            return
        os.killpg(self.host.pid, signal.SIGTERM)
        try:
            self.host.wait(timeout=15)
        except subprocess.TimeoutExpired:
            os.killpg(self.host.pid, signal.SIGKILL)
            self.host.wait(timeout=5)
        self.host = None

    def close(self):
        self.stop()
        self.model.shutdown()
        self.model.server_close()

    def post(self, path, data):
        req = Request(self.boot['endpoint'] + path, data=json.dumps(data).encode(),
                      headers={'Authorization': 'Bearer ' + self.boot['token'],
                               'Content-Type': 'application/json'}, method='POST')
        try:
            with HTTP.open(req, timeout=60) as r:
                return json.load(r)
        except HTTPError as e:
            raise Refused(e.code, e.read().decode(errors='replace')) from None

    def refused(self, path, data, expect=None):
        before = len(self.model.requests)
        rid = data.get('run_id')
        run_before = self.saved()['runs'].get(rid) if rid else None
        try:
            out = self.post(path, data)
        except Refused as e:
            assert e.code in (400, 404, 409, 422), (e.code, e.body)
            if expect:
                assert expect in e.body, (expect, e.body)
            time.sleep(0.5)
            text = data.get('text')
            if text:
                assert MARKER.fullmatch(text), f'refused start texts must be unique turn markers: {text!r}'
                leaked = [r for r in self.model.requests[before:] if text in wire_text(r)]
                assert not leaked, (f'model request carrying refused {path} {data.get("chat_id")}/{rid} {text!r}: '
                                    f'{describe(self.model.requests, before)}')
                self.forbid(text)
            if rid:
                assert self.saved()['runs'].get(rid) == run_before, f'refused {path} changed run {rid}'
            return e.body
        time.sleep(1)
        run = self.saved()['runs'].get(data.get('run_id'), {})
        raise AssertionError(f'unexpected acceptance {path}: {out} native_load={run.get("native_load")} '
                             f'model_requests={len(self.model.requests) - before}')

    def forbid(self, text):
        """A turn that was refused or stopped before dispatch: its text must
        never reach the model in any form, including as history of a later turn."""
        self.forbidden.add(text)

    def no_more_requests_for(self, text):
        """A dispatched run that was stopped (or settled Unknown): from now on
        no request may belong to it (its text may still appear as history)."""
        self.stopped_turns.append((text, len(self.model.requests)))

    def assert_refusals_never_reached_model(self):
        """Timing-free sweep over every model request of the test."""
        accepted = {r.get('input_text') for r in self.saved()['runs'].values()}
        for text in sorted(self.forbidden):
            assert text not in accepted, f'forbidden text was later accepted as a run: {text!r}'
            leaked = [i for i, r in enumerate(self.model.requests) if text in wire_text(r)]
            assert not leaked, (f'refused/pre-dispatch-stopped text reached the model: {text!r} in requests {leaked}: '
                                f'{[d for d in describe(self.model.requests) if d["index"] in leaked]}')
        for text, since in self.stopped_turns:
            late = [i for i, r in enumerate(self.model.requests) if i >= since and attributed(r, text)]
            assert not late, (f'stopped run {text!r} sent requests after its Stop: {late}: '
                              f'{[d for d in describe(self.model.requests) if d["index"] in late]}')
        return {'forbidden_texts': len(self.forbidden), 'stopped_runs': len(self.stopped_turns)}

    def saved(self):
        return json.loads((self.state / 'state.json').read_text())

    def turn(self, chat, n, decision, b, text=None, extra=None, kill_on_approval=False, started=None):
        runid = f'{n:x}' * 32 if n < 16 else None
        ids = {'chat_id': chat, 'run_id': runid}
        body = {**ids, 'text': text or f'turn {n} marker', 'tool_binding': b, **(extra or {})}
        start = started if started is not None else self.post('/v1/offline/start', body)
        claim = None
        answered = False
        deadline = time.monotonic() + 90
        snap = None
        while time.monotonic() < deadline:
            snap = self.post('/v1/offline/poll', ids)
            if claim is None:
                claim = self.post('/v1/offline/tools/claim', ids)['claim']
                if claim:
                    self.turn_ports = listening_ports(self.host.pid)
                    self.post('/v1/offline/tools/update', {
                        **ids, 'claim_id': claim['claim_id'], 'kind': 'interaction',
                        'interaction': {'id': f'approval{n}', 'tool': 'read_fixture',
                                        'arguments': claim['arguments'], 'interact_type': 'confirmation',
                                        'interact_config': {}}})
            if claim and snap.get('approval') and not answered:
                if kill_on_approval:
                    return start, ids, claim, snap
                self.post('/v1/offline/respond', {**ids, 'approval_id': f'approval{n}', 'decision': decision})
                got = self.post('/v1/offline/tools/decision', {**ids, 'claim_id': claim['claim_id'],
                                                                'interaction_id': f'approval{n}'})['decision']
                assert got == decision, got
                receipt = {'schema': 'openbox.tool.receipt.v1', 'chat_id': chat, 'operation_id': runid,
                           'call_id': claim['call_id'], 'binding_id': b['binding_id'],
                           'descriptor_digest': b['revision'], 'toolkit_id': 'fixture',
                           'tool_name': 'read_fixture', 'arguments_sha256': 'b' * 64,
                           'result_sha256': 'c' * 64, 'status': 'completed' if decision == 'allow' else 'failed',
                           'result': {'turn': n}}
                self.post('/v1/offline/tools/update', {
                    **ids, 'claim_id': claim['claim_id'], 'kind': 'result',
                    'result': {'content': [{'type': 'text', 'text': f'result {n}'}],
                               'isError': decision != 'allow', 'receipt': receipt}})
                answered = True
            if snap['state'] in ('completed', 'failed', 'unknown'):
                break
            time.sleep(0.05)
        assert snap and snap['state'] == 'completed' and answered, snap
        # exactly one tool call per turn: no further claim, no second result
        try:
            extra = self.post('/v1/offline/tools/claim', ids).get('claim')
        except Refused:
            extra = None
        assert not extra, f'second claim in one turn: {extra}'
        try:
            self.post('/v1/offline/tools/update', {**ids, 'claim_id': claim['claim_id'], 'kind': 'result',
                                                   'result': {'content': [{'type': 'text', 'text': 'again'}], 'isError': False}})
        except Refused:
            pass
        else:
            raise AssertionError('Host accepted a second result for one call')
        assert len(snap['tool_history']) == 1, snap['tool_history']
        return start, ids, claim, snap


def wire_text(request):
    return json.dumps(request)


MARKER = re.compile(r'turn \d+ marker')


def describe(requests, start=0):
    """Attribution summary for failure messages: index, owning turn, all turns."""
    out = []
    for i, r in enumerate(requests[start:], start):
        found = MARKER.findall(wire_text(r))
        out.append({'index': i, 'turn': found[-1] if found else None, 'carries': sorted(set(found))})
    return out


def attributed(request, text):
    """Whether a model request belongs to the turn whose user text is `text`.

    Turn texts are "turn N marker"; a request carries earlier turns as history
    and its own turn last, so it belongs to the last marker it contains. Any
    other text belongs to one refused attempt and must never appear as a JSON
    string value (exact match, so words inside a CLI system prompt do not count).
    Attribution by content, never by a global request count, keeps assertions
    exact while other runs (e.g. a disconnected start) legitimately talk to the
    model at the same time.
    """
    wire = wire_text(request)
    if MARKER.fullmatch(text):
        found = MARKER.findall(wire)
        return bool(found) and found[-1] == text
    return json.dumps(text) in wire


def run(engine):
    results = {}
    with tempfile.TemporaryDirectory(prefix='pupu-cold-matrix-') as tmp:
        h = Harness(engine, tmp)
        try:
            chat = 'cold-chat'
            # --- generation 1 on Host A --------------------------------------------------
            pid_a = h.launch()
            idle_a = engine_processes()  # the Host's own non-tool ACP process
            h.turn('legacy-chat', 8, 'allow', binding(8, scope=None, schema='openbox.tools.binding.v1'))
            start1, ids1, claim1, snap1 = h.turn(chat, 1, 'allow', binding(1))
            sid = start1['thread_id']
            run1_on_a = h.saved()['runs'][ids1['run_id']]
            st = h.saved()
            run1 = st['runs'][ids1['run_id']]
            assert st['generations'][chat]['run_id'] == ids1['run_id'], st['generations']
            assert st['generations'][chat]['generation'] == 1
            mode = 'default' if engine == 'claude' else 'read-only'
            assert run1['effective_config']['mode'] == mode, run1['effective_config']
            assert run1['recovery_identity']['closure'], run1['recovery_identity']
            results['effective_config'] = run1['effective_config']
            ports_a = [p for p in h.turn_ports if p != int(h.boot['endpoint'].rsplit(':', 1)[1])]
            assert ports_a, 'no tool broker listener observed during the turn'
            leftover = engine_processes()
            for _ in range(40):  # allow an exiting process to be reaped
                if set(leftover) <= set(idle_a):
                    break
                time.sleep(0.25)
                leftover = engine_processes()
            assert set(leftover) <= set(idle_a), subprocess.run(['/bin/ps', '-o', 'pid,ppid,pgid,stat,command', '-p', ','.join(map(str, leftover))], capture_output=True, text=True).stdout[:1500] +  f'owned tool-session processes survived a completed turn: {leftover} vs {idle_a}'
            h.stop()
            assert engine_processes() == [], 'engine processes survived Host exit'
            # --- Host B: negative matrix, every case refused before any model request -----
            pid_b = h.launch()
            idle_b = engine_processes()
            assert pid_b != pid_a and not set(idle_b) & set(idle_a), (idle_a, idle_b)
            results['process_identity'] = {'host_pid_changed': True, 'engine_pids_a': idle_a, 'engine_pids_b': idle_b}
            restored = h.post('/v1/offline/poll', ids1)
            assert restored['state'] == 'completed' and restored['tool_history'] == snap1['tool_history']
            h.refused('/v1/offline/respond', {**ids1, 'approval_id': 'approval1', 'decision': 'deny'})
            try:
                claim_again = h.post('/v1/offline/tools/claim', ids1).get('claim')
            except Refused:
                claim_again = None
            assert not claim_again, claim_again
            ids2 = {'chat_id': chat, 'run_id': '2' * 32}
            neg = {
                'scope_changed': ({'tool_binding': binding(2, scope='f' * 64)}, 'OPENBOX_TOOL_SELECTION_UNAVAILABLE'),
                'v1_binding_on_v2_chat': ({'tool_binding': binding(2, scope=None, schema='openbox.tools.binding.v1')}, 'OPENBOX_TOOL_SELECTION_UNAVAILABLE'),
                'descriptor_changed': ({'tool_binding': binding(2, description='changed')}, 'OPENBOX_TOOL_SELECTION_UNAVAILABLE'),
                'skill_added': ({'tool_binding': binding(2), 'skill_snapshot': skill_snapshot()}, RESTART),
                'model_changed': ({'tool_binding': binding(2), 'model_id': 'other-model'}, RESTART),
            }
            assert run1['effective_config']['model'], 'recoverable run must have a read-back model'
            neg['effort_changed'] = ({'tool_binding': binding(2), 'model_id': run1['effective_config']['model'],
                                      'reasoning_effort': 'not-the-pinned-effort'}, RESTART)
            for name, (extra, code) in neg.items():
                try:
                    # each refused attempt gets its own turn marker, so a late leak
                    # can never hide behind the later accepted turn 2
                    h.refused('/v1/offline/start', {**ids2, 'text': f'turn {31 + list(neg).index(name)} marker', **extra}, code)
                except AssertionError as e:
                    raise AssertionError(f'{name}: {e}') from None
                results[name] = 'refused_before_prompt'
            # a chat established with a v1 binding has no recoverable identity
            h.refused('/v1/offline/start', {'chat_id': 'legacy-chat', 'run_id': '9' * 32, 'text': 'turn 38 marker',
                                            'tool_binding': binding(9, scope=None, schema='openbox.tools.binding.v1')}, RESTART)
            results['legacy_v1_chat'] = 'refused_before_prompt'
            assert h.saved()['threads'][chat] == sid
            # old Host A broker/listener endpoints are gone with its process
            assert ports_a and all(refused_connection(p) for p in ports_a), ports_a
            results['old_broker_endpoints'] = f'{len(ports_a)} refused'
            # --- positive cold recovery: generation 2 on Host B -------------------------------
            wire_before = len(h.model.requests)
            start2, ids2, claim2, snap2 = h.turn(chat, 2, 'deny', binding(2))
            assert start2['thread_id'] == sid
            new_wire = h.model.requests[wire_before:]
            if os.environ.get('COLD_DEBUG_WIRE'):
                Path(os.environ['COLD_DEBUG_WIRE'] + f'.{engine}.json').write_text(json.dumps(h.model.requests, indent=1))
            assert new_wire, 'no model request for recovered turn'
            assert all('turn 2 marker' in wire_text(r) for r in new_wire), 'model request without new turn input'
            # Agent-loop requests carry the selected tool; auxiliary ones (e.g. title) do not.
            main = [r for r in new_wire if 'read_fixture' in json.dumps(r.get('tools', []))]
            assert main and all('turn 1 marker' in wire_text(r) for r in main), 'native history not in recovered model input'
            # recovered history is not duplicated: the prior user turn appears exactly
            # once in each agent-loop request (same count as in the original turn)
            original_main = [r for r in h.model.requests[:wire_before] if 'read_fixture' in json.dumps(r.get('tools', []))]
            per_request = {wire_text(r).count('turn 1 marker') for r in original_main if 'turn 1 marker' in wire_text(r)}
            assert all(wire_text(r).count('turn 1 marker') in per_request for r in main), (per_request, [wire_text(r).count('turn 1 marker') for r in main])
            results['history_marker_count'] = sorted(per_request)
            assert claim2['call_id'] != claim1['call_id']
            st = h.saved()
            run2 = st['runs'][ids2['run_id']]
            assert run2['cold_recovery']['from_run'] == ids1['run_id'], run2['cold_recovery']
            assert run2['effective_config'] == run1['effective_config']
            assert run2['recovery_identity'] == run1['recovery_identity']
            assert st['generations'][chat]['run_id'] == ids2['run_id'] and st['generations'][chat]['generation'] == 2
            assert st['runs'][ids1['run_id']]['tool_history'] == snap1['tool_history']
            assert len(snap2['tool_history']) == 1 and snap2['approval_history'][0]['decision'] == 'deny'
            # prior run record is untouched by load/replay and the new turn
            assert st['runs'][ids1['run_id']] == run1_on_a, 'prior run record changed by recovery'
            # late results / stale claims cannot reach either run
            for late_ids, late_claim in ((ids1, claim1), (ids2, claim2)):
                h.refused('/v1/offline/tools/update', {**late_ids, 'claim_id': late_claim['claim_id'], 'kind': 'result',
                                                       'result': {'content': [{'type': 'text', 'text': 'late'}], 'isError': False}})
                try:
                    again_claim = h.post('/v1/offline/tools/claim', late_ids).get('claim')
                except Refused:
                    again_claim = None
                assert not again_claim, again_claim
            assert h.saved()['runs'][ids2['run_id']]['tool_history'] == snap2['tool_history']
            results['late_results'] = 'rejected_no_effect'
            results['native_load_replay'] = run2['native_load']
            results['recovered'] = {'same_native_session': True, 'new_call': True,
                                    'history_in_model_input': True, 'prior_receipt_preserved': True}
            # same-run replay returns the recorded result and dispatches nothing
            before = len(h.model.requests)
            again = h.post('/v1/offline/start', {**ids2, 'text': 'turn 2 marker', 'tool_binding': binding(2)})
            assert again['run_id'] == ids2['run_id'] and again['thread_id'] == sid
            time.sleep(0.5)
            assert not [r for r in h.model.requests[before:] if attributed(r, 'turn 2 marker')], 'replay re-dispatched'
            assert h.saved()['runs'][ids2['run_id']]['state'] == 'completed'
            h.refused('/v1/offline/start', {**ids2, 'text': 'turn 39 marker', 'tool_binding': binding(2)}, 'run identity conflict')
            results['same_run_replay'] = 'recorded_result_no_dispatch'
            # --- repeat restart: generation 3 on Host C -----------------------------------------
            h.stop()
            h.launch()
            # concurrent cold recoveries of the same chat: exactly one is admitted
            outcomes = {}
            def racer(n):
                body = {'chat_id': chat, 'run_id': f'{n:x}' * 32, 'text': f'turn {n} marker', 'tool_binding': binding(n)}
                try:
                    outcomes[n] = h.post('/v1/offline/start', body)
                except Refused as e:
                    outcomes[n] = e
            wire_before = len(h.model.requests)
            racers = [threading.Thread(target=racer, args=(n,)) for n in (3, 10)]
            for t in racers: t.start()
            for t in racers: t.join(timeout=120)
            won = [n for n, o in outcomes.items() if not isinstance(o, Refused)]
            lost = [n for n, o in outcomes.items() if isinstance(o, Refused)]
            assert len(won) == 1 and len(lost) == 1, outcomes
            assert 'chat busy' in outcomes[lost[0]].body, outcomes[lost[0]].body
            n3 = won[0]
            start3, ids3, _, _ = h.turn(chat, n3, 'allow', binding(n3), started=outcomes[n3])
            assert f'{lost[0]:x}' * 32 not in h.saved()['runs'], 'refused racer left a run record'
            assert all(f'turn {lost[0]} marker' not in wire_text(r) for r in h.model.requests[wire_before:])
            assert start3['thread_id'] == sid and h.saved()['generations'][chat]['generation'] == 3
            results['concurrent_recovery'] = 'one_admitted_other_refused_no_dispatch'
            results['repeat_restart'] = 'recovered'
            # --- missing native transcript refuses before prompt, no session/new -------------
            h.stop()
            transcripts = [p for p in h.state.rglob('*.jsonl') if sid in p.read_text(errors='ignore') or sid in p.name]
            assert transcripts, 'native transcript not found under private state'
            if engine == 'codex':  # Codex 0.172 also keeps thread history in SQLite
                transcripts += [p for p in (h.state / 'home').glob('thread_history_1.sqlite*')]
            hidden = []
            for p in transcripts:
                q = p.with_name(p.name + '.hidden')
                p.rename(q)
                hidden.append((q, p))
            h.launch()
            h.refused('/v1/offline/start', {'chat_id': chat, 'run_id': '4' * 32, 'text': 'turn 4 marker',
                                            'tool_binding': binding(4)}, RESTART)
            assert h.saved()['threads'][chat] == sid
            results['missing_transcript'] = 'refused_before_prompt'
            h.stop()
            for q, p in hidden:
                q.rename(p)
            # --- corrupted (present but unreadable) native history: refused, no session/new ----
            originals = [(p, p.read_bytes()) for _, p in hidden]
            for p, data in originals:
                p.write_bytes(os.urandom(max(len(data), 4096)))
            h.launch()
            h.refused('/v1/offline/start', {'chat_id': chat, 'run_id': '4' * 32, 'text': 'turn 4 marker',
                                            'tool_binding': binding(4)}, RESTART)
            assert h.saved()['threads'][chat] == sid
            results['corrupt_transcript'] = 'refused_before_prompt'
            h.stop()
            for p, data in originals:
                p.write_bytes(data)
            # --- tampered persisted identity: Host refuses to load the state ----------------
            saved = h.saved()
            tampered = json.loads(json.dumps(saved))
            tampered['runs'][ids3['run_id']]['effective_config']['mode'] = 'bypassPermissions'
            raw = (h.state / 'state.json').read_bytes()
            (h.state / 'state.json').write_text(json.dumps(tampered))
            try:
                h.launch()
            except RuntimeError as e:
                assert 'invalid recovery generation' in str(e), e
                results['tampered_identity'] = 'host_refused_state'
            else:
                raise AssertionError('tampered recovery identity accepted')
            (h.state / 'state.json').write_bytes(raw)
            # --- unknown at restart: in-flight approval becomes Unknown and blocks ------------
            h.launch()
            uchat = 'unknown-chat'
            ustart, uids, uclaim, usnap = h.turn(uchat, 5, 'allow', binding(5), kill_on_approval=True)
            h.stop()
            h.launch()
            h.no_more_requests_for('turn 5 marker')  # Unknown after restart: never redone
            assert h.post('/v1/offline/poll', uids)['state'] == 'unknown'
            h.refused('/v1/offline/respond', {**uids, 'approval_id': 'approval5', 'decision': 'allow'})
            h.refused('/v1/offline/start', {'chat_id': uchat, 'run_id': '6' * 32, 'text': 'turn 40 marker',
                                            'tool_binding': binding(6)}, 'chat busy')
            assert not h.saved()['generations'].get(uchat)
            results['unknown_at_restart'] = 'blocked_no_retry'
            # finally the original chat still recovers after all of the above
            start7, _, _, _ = h.turn(chat, 7, 'allow', binding(7))
            assert start7['thread_id'] == sid
            results['after_negatives'] = 'recovered'
            # --- interrupted recovery, both branches made deterministic ---------------------
            def interrupted(ichat, n, kill_when):
                istart, _, _, _ = h.turn(ichat, n, 'allow', binding(n))
                h.stop()
                h.launch()
                idle = set(engine_processes())
                iwire = len(h.model.requests)
                rid = f'{n + 1:x}' * 32
                box = {}
                def inflight():
                    try:
                        box['r'] = h.post('/v1/offline/start', {'chat_id': ichat, 'run_id': rid, 'text': f'turn {n + 1} marker',
                                                                'tool_binding': binding(n + 1)})
                    except Exception as e:  # connection reset by the kill is expected
                        box['r'] = e
                t = threading.Thread(target=inflight); t.start()
                deadline = time.monotonic() + 60
                while not kill_when(idle, iwire, n + 1):
                    assert time.monotonic() < deadline, 'kill point never reached'
                    time.sleep(0.002)
                os.killpg(h.host.pid, signal.SIGKILL); h.host.wait(timeout=10); h.host = None
                t.join(timeout=30)
                for _ in range(40):
                    if not engine_processes():
                        break
                    time.sleep(0.25)
                assert engine_processes() == [], 'engine processes survived Host SIGKILL'
                h.launch()
                st = h.saved()
                assert st['threads'][ichat] == istart['thread_id']
                return istart, rid, st['runs'].get(rid), iwire
            # (a) killed as soon as the new owned engine process exists: before the run
            #     is recorded, nothing reached the model, the chat recovers normally
            istart, rid, partial, iwire = interrupted(
                'interrupted-early', 11, lambda idle, w, m_: bool(set(engine_processes()) - idle))
            assert partial is None, partial
            assert all('turn 12 marker' not in wire_text(r) for r in h.model.requests[iwire:])
            h.forbid('turn 12 marker')
            s13, _, _, _ = h.turn('interrupted-early', 13, 'allow', binding(13))
            assert s13['thread_id'] == istart['thread_id']
            results['interrupted_before_record'] = 'no_run_no_dispatch_then_recovered'
            # (b) killed once the model has received the new turn: the run was recorded
            #     and may have had effects, so it is Unknown, blocks and is never redone
            istart, rid, partial, iwire = interrupted(
                'interrupted-late', 14, lambda idle, w, m_: any(f'turn {m_} marker' in wire_text(r) for r in h.model.requests[w:]))
            assert partial is not None and partial['state'] == 'unknown', partial
            h.no_more_requests_for('turn 15 marker')
            before = len(h.model.requests)
            h.refused('/v1/offline/start', {'chat_id': 'interrupted-late', 'run_id': '0' * 32, 'text': 'turn 41 marker',
                                            'tool_binding': binding(16)}, 'chat busy')
            time.sleep(1)
            assert not [r for r in h.model.requests[before:] if attributed(r, 'turn 15 marker')], 'unknown run was re-dispatched'
            results['interrupted_after_record'] = 'unknown_blocked_not_redone'
            results['refused_texts_never_sent'] = h.assert_refusals_never_reached_model()
        finally:
            h.close()
    return results



if __name__ == '__main__':
    failed = False
    for engine in ENGINES:
        try:
            print(json.dumps({'engine': engine, 'result': 'PASS', **run(engine)}), flush=True)
        except Exception as e:  # report every engine, then fail
            failed = True
            print(json.dumps({'engine': engine, 'result': 'FAIL', 'error': f'{type(e).__name__}: {e}'[:3000]}), flush=True)
    print(json.dumps({'scope': 'Host-only pinned ACP/CLI + local fixture model + stub executor',
                      'not_run': ['PuPu Main/sidecar', 'Unchain runtime', 'GUI', 'vendor model/auth',
                                  'valid-but-different model/effort values (fixture catalogs advertise one model; Codex reports no effort option)']}))
    sys.exit(1 if failed else 0)
