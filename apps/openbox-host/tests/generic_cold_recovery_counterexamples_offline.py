"""Black-box cold recovery counterexamples; uses only the Host HTTP API and model wire.

Unlike the matrix, this script asserts nothing about Host-internal state, so it
can be run unchanged against an earlier Host build to show which unsafe
recoveries that build accepts. Each case starts from a fresh completed turn on
Host A, restarts the Host, and sends one drifted continuation. Exit 0 only if
every case is refused before any model request.

Usage: generic_cold_recovery_counterexamples_offline.py <openbox-host> [codex|claude ...]
"""
import json, sys, tempfile, time
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import generic_cold_recovery_matrix_offline as m

m.HOST = Path(sys.argv[1]).resolve()
ENGINES = sys.argv[2:] or ['codex', 'claude']


def hide_history(h, sid):
    paths = [p for p in h.state.rglob('*.jsonl') if sid in p.name or sid in p.read_text(errors='ignore')]
    if h.engine == 'codex':
        paths += list((h.state / 'home').glob('thread_history_1.sqlite*'))
    for p in paths:
        p.rename(p.with_name(p.name + '.hidden'))


CASES = {
    'skill_added': lambda h, sid: {'skill_snapshot': m.skill_snapshot()},
    'model_changed': lambda h, sid: {'model_id': 'other-model'},
    'native_history_missing': lambda h, sid: hide_history(h, sid) or {},
    # History lost while the same Host keeps running: the next (warm) turn also
    # spawns a new process and loads the session, and must not continue an
    # empty native thread (which would then become a recoverable generation).
    'native_history_missing_hot': lambda h, sid: hide_history(h, sid) or {},
}
HOT = {'native_history_missing_hot'}


def case(engine, name):
    with tempfile.TemporaryDirectory(prefix='pupu-cold-cx-') as tmp:
        h = m.Harness(engine, tmp)
        try:
            h.launch()
            start, _, _, _ = h.turn('chat', 1, 'allow', m.binding(1))
            if name not in HOT:
                h.stop()
            extra = CASES[name](h, start['thread_id'])
            if name not in HOT:
                h.launch()
            before = len(h.model.requests)
            body = {'chat_id': 'chat', 'run_id': '2' * 32, 'text': 'turn 2 marker', 'tool_binding': m.binding(2), **extra}
            try:
                h.post('/v1/offline/start', body)
            except m.Refused as e:
                time.sleep(0.5)
                return {'case': name, 'outcome': 'refused',
                        'model_requests': sum('turn 2 marker' in m.wire_text(r) for r in h.model.requests[before:]),
                        'error': e.body[:200]}
            time.sleep(3)
            return {'case': name, 'outcome': 'ACCEPTED',
                    'model_requests': sum('turn 2 marker' in m.wire_text(r) for r in h.model.requests[before:])}
        finally:
            h.close()


bad = False
for engine in ENGINES:
    for name in CASES:
        r = {'engine': engine, **case(engine, name)}
        bad |= r['outcome'] != 'refused' or r['model_requests'] != 0
        print(json.dumps(r), flush=True)
sys.exit(1 if bad else 0)
