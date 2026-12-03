"""C3 Box mode admission: a PuPu chat Host started with --box-template never
starts a host engine process and refuses every session operation before
dispatch, with the template admission reason. No VM is started and no Box
execution is claimed (this Host build has none yet).

The template's assets are synthetic files with real digests; admission checks
digests, not VM bootability. The expected reason depends on this machine's
`kern.hv_support`: without a hypervisor the backend is unavailable before any
asset is read.

Usage: box_admission_offline.py <openbox-host> [codex|claude ...]
"""
import hashlib, json, os, subprocess, sys, tempfile, time
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import generic_cold_recovery_matrix_offline as m

m.HOST = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
ENGINES = sys.argv[2:] or ['codex', 'claude']


def hv_supported():
    out = subprocess.run(['/usr/sbin/sysctl', '-n', 'kern.hv_support'], capture_output=True, text=True)
    return out.stdout.strip() == '1'


def asset(root, rel, data):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return {'path': rel, 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()}


def template(root):
    return {
        'schema': 'openbox.box.template.v1', 'revision': 'c3-slice1-test',
        'backend': {'name': 'vfkit', 'version': '0.6.4', 'binary': asset(root, 'vfkit', b'synthetic vfkit')},
        'guest': {'kernel': asset(root, 'guest/kernel', b'k'), 'initrd': asset(root, 'guest/initrd', b'i'),
                  'modloop': asset(root, 'guest/modloop', b'm'), 'agent': asset(root, 'guest/agent', b'a')},
        'closure': [asset(root, 'closure/cli', b'cli')],
        'resources': {'vcpu': 2, 'memory_mib': 2048, 'tmpfs_mib': 256},
        'guarantees': {'network': 'model_proxy', 'workspace': 'read_write'},
    }


def case(engine, tmp, label, template_path, expect_reason):
    (Path(tmp) / ('host-' + label)).mkdir()
    h = m.Harness(engine, Path(tmp) / ('host-' + label))
    h.cold_resume = False
    try:
        if template_path is None:
            h.launch()
            box = h.post('/v1/offline/box_capabilities', {})
            assert box == {'schema': 'openbox.offline.box-capabilities.v1', 'execution': 'not_configured',
                           'reason': None, 'template_digest': None}, box
            return {'box': 'not_configured'}
        def launch_with_box(self):
            argv_tail = ['--box-template', str(template_path)]
            self.host = subprocess.Popen(
                [str(m.HOST), '--offline-pupu-chat-acp', self.engine, str(self.state), str(m.ASSETS),
                 str(m.NODE) if self.engine == 'codex' else '-', str(self.model.server_port)] + argv_tail,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
            line = self.host.stdout.readline()
            if not line:
                raise RuntimeError('host startup failed: ' + self.host.stderr.read()[:1000])
            self.boot = json.loads(line)
            return self.host.pid

        launch_with_box(h)
        time.sleep(1)
        # no host engine process in Box mode: nothing to fall back to
        assert m.engine_processes() == [], f'host engine process started in Box mode: {m.engine_processes()}'
        box = h.post('/v1/offline/box_capabilities', {})
        assert box['schema'] == 'openbox.offline.box-capabilities.v1' and box['execution'] == 'unavailable', box
        assert box['reason'] == expect_reason, (box, expect_reason)
        caps = h.post('/v1/offline/capabilities', {})
        assert caps['pupu_tools_cold_resume'] == 0, caps
        ids = {'chat_id': 'box-chat', 'run_id': '1' * 32}
        refusals = {}
        for path, body in (('/v1/offline/start', {**ids, 'text': 'turn 1 marker', 'tool_binding': m.binding(1)}),
                           ('/v1/offline/start', {**ids, 'text': 'turn 1 marker'}),
                           ('/v1/offline/poll', ids), ('/v1/offline/cancel', ids),
                           ('/v1/offline/respond', {**ids, 'approval_id': 'a', 'decision': 'allow'}),
                           ('/v1/offline/tools/claim', ids), ('/v1/offline/media_capabilities', {})):
            try:
                out = h.post(path, body)
            except m.Refused as e:
                assert e.code == 409 and json.loads(e.body) == {'error': expect_reason}, (path, e.code, e.body)
                refusals[path] = e.code
            else:
                raise AssertionError(f'{path} accepted in Box mode: {out}')
        time.sleep(0.5)
        assert h.model.requests == [], 'a model request was made in Box mode'
        assert m.engine_processes() == [], 'an engine process started after a Box-mode refusal'
        assert not (h.state / 'state.json').exists(), 'Box mode wrote host session state'
        return {'reason': box['reason'], 'digest': box['template_digest'], 'refused': sorted(refusals)}
    finally:
        h.close()


def run(engine):
    hv = hv_supported()
    out = {'hv_support': hv}
    with tempfile.TemporaryDirectory(prefix='openbox-box-') as tmp:
        tmp = Path(tmp)
        good = tmp / 'good'
        good.mkdir()
        t = template(good)
        (good / 'template.json').write_text(json.dumps(t))
        out['no_box_flag'] = case(engine, tmp, 'plain', None, None)
        ok_reason = 'OPENBOX_BOX_EXECUTION_UNAVAILABLE' if hv else 'OPENBOX_BOX_BACKEND_UNAVAILABLE'
        out['valid_template'] = case(engine, tmp, 'valid', good / 'template.json', ok_reason)
        if hv:
            assert out['valid_template']['digest'] and len(out['valid_template']['digest']) == 64
        bad = tmp / 'tampered'
        bad.mkdir()
        t2 = template(bad)
        (bad / 'closure' / 'cli').write_bytes(b'CLI')  # same size, different bytes
        (bad / 'template.json').write_text(json.dumps(t2))
        out['tampered_asset'] = case(engine, tmp, 'tampered', bad / 'template.json',
                                     'OPENBOX_BOX_ASSET_MISMATCH' if hv else 'OPENBOX_BOX_BACKEND_UNAVAILABLE')
        if not hv:
            print('NOT_RUN: asset digest refusal through the Host binary needs kern.hv_support=1 '
                  '(covered by box_template unit tests)', flush=True)
        inv = tmp / 'invalid'
        inv.mkdir()
        t3 = template(inv)
        t3['extra'] = True
        (inv / 'template.json').write_text(json.dumps(t3))
        out['unknown_field'] = case(engine, tmp, 'invalid', inv / 'template.json', 'OPENBOX_BOX_TEMPLATE_INVALID')
        t4 = template(inv)
        t4['resources']['memory_mib'] = 4096
        (inv / 'over.json').write_text(json.dumps(t4))
        out['over_policy'] = case(engine, tmp, 'over', inv / 'over.json', 'OPENBOX_BOX_TEMPLATE_INVALID')
        # relative template path: the Host refuses to start at all
        (tmp / 'relative').mkdir()
        h = m.Harness(engine, tmp / 'relative')
        try:
            proc = subprocess.run(
                [str(m.HOST), '--offline-pupu-chat-acp', engine, str(h.state), str(m.ASSETS),
                 str(m.NODE) if engine == 'codex' else '-', str(h.model.server_port), '--box-template', 'template.json'],
                capture_output=True, text=True, timeout=30)
            assert proc.returncode != 0 and not proc.stdout.strip(), (proc.returncode, proc.stdout)
            out['relative_path'] = 'host_refused_to_start'
        finally:
            h.close()
    return out


if __name__ == '__main__':
    failed = False
    for engine in ENGINES:
        try:
            print(json.dumps({'engine': engine, 'result': 'PASS', **run(engine)}), flush=True)
        except Exception as e:
            failed = True
            print(json.dumps({'engine': engine, 'result': 'FAIL', 'error': f'{type(e).__name__}: {e}'[:2000]}), flush=True)
    sys.exit(1 if failed else 0)
