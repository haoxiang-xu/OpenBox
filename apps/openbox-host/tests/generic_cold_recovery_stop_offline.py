"""Stop during a stalled cold recovery, and per-mode cold-resume capability.

Pinned real Codex / Claude ACP+CLI, local fixture model, stub executor, private
state. No vendor service, account or credential; official mode is started under
a Seatbelt profile that denies all non-loopback network.

The stall is a real native barrier, not a Host hook. Claude: before the
restart the chat's session transcript is replaced by a FIFO, so session/load
blocks reading it; that file is read only by session/load, but the exact
ACP request in flight is not observed from outside. Codex: the new tool-session Codex engine
processes (Node-hosted ACP adapter and Codex CLI) are SIGSTOPped as soon as
they appear after the cold start begins, so the start blocks inside native
work (initialize or thread/resume; the exact ACP request in flight is not
observable from outside and is not claimed).
Official mode is checked with Claude only: the official Codex child already
runs under its own Seatbelt profile, which cannot be nested.

Usage: generic_cold_recovery_stop_offline.py <openbox-host> [codex|claude ...]
"""
import json, os, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import generic_cold_recovery_matrix_offline as m

m.HOST = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
ENGINES = sys.argv[2:] or ['codex', 'claude']
STOP_DEADLINE = 10.0  # a single stalled native RPC may otherwise hold for 120 s


def codex_cli_pids():
    """Pinned Codex engine processes actually executing: the Node-hosted ACP
    adapter and the Codex CLI (not e.g. the Host's shasum digest check, whose
    argv merely names those files)."""
    out = subprocess.run(['/bin/ps', '-axo', 'pid=,command='], capture_output=True, text=True).stdout
    cli = str(m.ASSETS / 'codex-v0.172.0' / 'codex-aarch64-apple-darwin')
    adapter = str(m.ASSETS / 'codex-acp-v2.12.1' / 'dist' / 'index.js')
    pids = set()
    for line in out.splitlines():
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        command = parts[1]
        if command.startswith(cli) or (command.startswith(str(m.NODE)) and adapter in command):
            pids.add(int(parts[0]))
    return pids


def stall_codex_until(baseline, done, stopped):
    while not done.is_set():
        for pid in codex_cli_pids() - baseline - stopped:
            try:
                os.kill(pid, signal.SIGSTOP)
                stopped.add(pid)
            except ProcessLookupError:
                pass
        time.sleep(0.005)


def stall_history(h, sid):
    if h.engine != 'claude':
        return []
    targets = [p for p in h.state.rglob('*.jsonl') if sid in p.name]
    assert targets, 'native history store not found'
    saved = []
    for p in targets:
        data = p.read_bytes()
        p.rename(p.with_name(p.name + '.orig'))
        os.mkfifo(p, 0o600)
        saved.append((p, data))
    return saved


def unstall(h, saved):
    for p, _ in saved:
        try:  # wake any still-blocked reader so nothing hangs; never feeds data
            fd = os.open(p, os.O_WRONLY | os.O_NONBLOCK)
            os.close(fd)
        except OSError:
            pass
        p.unlink()
        p.with_name(p.name + '.orig').rename(p)


def post_and_disconnect(h, path, body, linger=0.5):
    """Send a request, then close the socket before any response (client gone)."""
    import socket
    from urllib.parse import urlsplit
    url = urlsplit(h.boot['endpoint'])
    data = json.dumps(body).encode()
    head = (f'POST {path} HTTP/1.1\r\nHost: {url.netloc}\r\nAuthorization: Bearer {h.boot["token"]}\r\n'
            f'Content-Type: application/json\r\nContent-Length: {len(data)}\r\n\r\n').encode()
    with socket.create_connection((url.hostname, url.port), timeout=5) as sock:
        sock.sendall(head + data)
        time.sleep(linger)


def timed_stop(h, ids):
    t0 = time.monotonic()
    try:
        result = h.post('/v1/offline/cancel', ids)
    except m.Refused as e:
        result = {'refused': e.body}
    return result, time.monotonic() - t0


def stop_matrix(engine):
    out = {}
    with tempfile.TemporaryDirectory(prefix='pupu-cold-stop-') as tmp:
        h = m.Harness(engine, tmp)
        try:
            h.launch()
            start1, _, _, _ = h.turn('stall-chat', 1, 'allow', m.binding(1))
            sid = start1['thread_id']
            h.stop()
            saved = stall_history(h, sid)
            h.launch()
            # chat B: an ordinary run waiting for approval on the same Host
            _, ids_b, _, _ = h.turn('other-chat', 2, 'allow', m.binding(2), kill_on_approval=True)
            # chat A: cold recovery that blocks on the native history barrier
            ids_a = {'chat_id': 'stall-chat', 'run_id': '3' * 32}
            box = {}
            def start_a():
                try:
                    box['r'] = h.post('/v1/offline/start', {**ids_a, 'text': 'turn 3 marker', 'tool_binding': m.binding(3)})
                except m.Refused as e:
                    box['r'] = e
            wire_before = len(h.model.requests)
            done, stopped = threading.Event(), set()
            if engine == 'codex':
                staller = threading.Thread(target=stall_codex_until, args=(codex_cli_pids(), done, stopped), daemon=True)
                staller.start()
            t = threading.Thread(target=start_a)
            t.start()
            time.sleep(3)
            assert t.is_alive(), f'cold start was not stalled by the native barrier: {box}'
            # 0. a start of a third chat queued behind A's stalled recovery is stoppable
            ids_c = {'chat_id': 'queued-chat', 'run_id': '5' * 32}
            def start_c():
                try:
                    box['c'] = h.post('/v1/offline/start', {**ids_c, 'text': 'turn 5 marker', 'tool_binding': m.binding(5)})
                except m.Refused as e:
                    box['c'] = e
            tc = threading.Thread(target=start_c)
            tc.start()
            time.sleep(1)
            assert tc.is_alive(), f'queued start did not queue: {box.get("c")}'
            result_c, took_c = timed_stop(h, ids_c)
            assert took_c < STOP_DEADLINE, f'Stop of queued start blocked {took_c:.1f}s: {result_c}'
            assert result_c == {'schema': 'openbox.offline.cancel.v1', 'status': 'cancelled',
                                'cleanup': 'not_applicable', 'effects': 'unchanged'}, result_c
            tc.join(timeout=STOP_DEADLINE)
            assert not tc.is_alive() and isinstance(box.get('c'), m.Refused) and 'OPENBOX_CANCELLED_BEFORE_DISPATCH' in box['c'].body, box.get('c')
            out['stop_queued_start'] = {'seconds': round(took_c, 2), **result_c}
            # 0b. an identical duplicate queued behind its original is stopped too
            ids_d = {'chat_id': 'dup-chat', 'run_id': '8' * 32}
            dup = {}
            def start_d(key):
                try:
                    dup[key] = h.post('/v1/offline/start', {**ids_d, 'text': 'turn 8 marker', 'tool_binding': m.binding(8)})
                except m.Refused as e:
                    dup[key] = e
            td = [threading.Thread(target=start_d, args=(k,)) for k in ('first', 'duplicate')]
            td[0].start(); time.sleep(0.3); td[1].start(); time.sleep(0.5)
            assert all(t_.is_alive() for t_ in td), f'duplicate starts did not queue: {dup}'
            result_d, took_d = timed_stop(h, ids_d)
            assert took_d < STOP_DEADLINE and result_d.get('status') == 'cancelled', (took_d, result_d)
            for t_ in td:
                t_.join(timeout=STOP_DEADLINE)
            assert all(isinstance(dup.get(k), m.Refused) and 'OPENBOX_CANCELLED_BEFORE_DISPATCH' in dup[k].body
                       for k in ('first', 'duplicate')), dup
            out['stop_queued_duplicate'] = {'seconds': round(took_d, 2), **result_d}
            # 0c. client disconnects while its start is queued: the start keeps its
            #     registration, so Stop still answers "cancelled" promptly
            ids_e = {'chat_id': 'gone-chat', 'run_id': '9' * 32}
            post_and_disconnect(h, '/v1/offline/start', {**ids_e, 'text': 'turn 9 marker', 'tool_binding': m.binding(9)})
            result_e, took_e = timed_stop(h, ids_e)
            assert took_e < STOP_DEADLINE, f'Stop after client disconnect blocked {took_e:.1f}s: {result_e}'
            assert result_e == {'schema': 'openbox.offline.cancel.v1', 'status': 'cancelled',
                                'cleanup': 'not_applicable', 'effects': 'unchanged'}, result_e
            t0 = time.monotonic()
            h.refused('/v1/offline/start', {**ids_e, 'text': 'turn 9 marker', 'tool_binding': m.binding(9)},
                      'OPENBOX_CANCELLED_BEFORE_DISPATCH')
            assert time.monotonic() - t0 < STOP_DEADLINE
            out['disconnected_then_stopped'] = {'seconds': round(took_e, 2), **result_e}
            # 0d. client disconnects and never stops: the start runs to completion
            #     on its own task once admitted; its outcome is retrievable later
            ids_f = {'chat_id': 'gone2-chat', 'run_id': 'a' * 32}
            post_and_disconnect(h, '/v1/offline/start', {**ids_f, 'text': 'turn 10 marker', 'tool_binding': m.binding(10)})
            # 1. Stop of another chat is not blocked by A's stalled recovery
            result_b, took_b = timed_stop(h, ids_b)
            h.no_more_requests_for('turn 2 marker')  # B was dispatched and is now stopped
            assert took_b < STOP_DEADLINE, f'Stop of other chat blocked {took_b:.1f}s: {result_b}'
            assert result_b.get('status') == 'cancelled', result_b
            out['stop_other_chat'] = {'seconds': round(took_b, 2), **result_b}
            assert t.is_alive(), 'stopping chat B disturbed chat A'
            # 2. Stop of the stalled recovery itself returns promptly and fences dispatch
            # Stop stalling before A releases admission: the disconnected start F
            # spawns its own engine once admitted and must not be stalled.
            done.set()
            result_a, took_a = timed_stop(h, ids_a)
            if os.environ.get('OPENBOX_TEST_FORCE_OVERLAP') == '1':
                # Characterization mode for the CI failure "model request after
                # refusal": keep refusing while the disconnected start F (gone2-chat)
                # is admitted and dispatches, then record which turn every request
                # that arrived meanwhile belongs to. Requires: all are F's turn 10.
                overlap_from = len(h.model.requests)
                t_end = time.monotonic() + 15
                refusals = 0
                while time.monotonic() < t_end:
                    h.refused('/v1/offline/start', {**ids_e, 'text': 'turn 9 marker', 'tool_binding': m.binding(9)},
                              'OPENBOX_CANCELLED_BEFORE_DISPATCH')
                    refusals += 1
                during = m.describe(h.model.requests, overlap_from)
                assert during, 'overlap mode: F did not dispatch during the refusals'
                assert all(d['turn'] == 'turn 10 marker' for d in during), during
                out['overlap_attribution'] = {'refusals': refusals, 'requests_during': during}
            assert took_a < STOP_DEADLINE, f'Stop of stalled recovery blocked {took_a:.1f}s: {result_a}'
            assert result_a == {'schema': 'openbox.offline.cancel.v1', 'status': 'cancelled',
                                'cleanup': 'confirmed', 'effects': 'unchanged'}, result_a
            t.join(timeout=STOP_DEADLINE)
            assert not t.is_alive() and isinstance(box.get('r'), m.Refused), box
            assert 'OPENBOX_CANCELLED_BEFORE_DISPATCH' in box['r'].body, box['r'].body
            out['stop_stalled_recovery'] = {'seconds': round(took_a, 2), **result_a}
            done.set()
            for pid in stopped:  # Stop must already have killed them; resume any survivor
                for _ in range(40):  # give the kernel/parent a moment to reap
                    stat = subprocess.run(['/bin/ps', '-o', 'stat=', '-p', str(pid)], capture_output=True, text=True).stdout.strip()
                    if not stat or stat.startswith('Z'):
                        break
                    time.sleep(0.1)
                if stat and not stat.startswith('Z'):
                    os.kill(pid, signal.SIGCONT)
                    out.setdefault('survivors', []).append(f'{pid}:{stat}')
            assert 'survivors' not in out, f'stalled native processes survived Stop: {out["survivors"]}'
            if engine == 'codex':
                assert stopped, 'no Codex CLI process was stalled'
                out['stalled_codex_processes'] = len(stopped)
            unstall(h, saved)
            time.sleep(2)
            assert all('turn 3 marker' not in m.wire_text(r) for r in h.model.requests[wire_before:]), 'cancelled recovery reached the model'
            st = h.saved()
            assert ids_a['run_id'] not in st['runs'], 'cancelled pre-dispatch start left a run record'
            assert ids_c['run_id'] not in st['runs'] and 'queued-chat' not in st['threads'], 'stopped queued start ran'
            assert ids_d['run_id'] not in st['runs'] and 'dup-chat' not in st['threads'], 'stopped duplicate ran'
            assert all('turn 8 marker' not in m.wire_text(r) for r in h.model.requests), 'stopped duplicate reached the model'
            assert all('turn 5 marker' not in m.wire_text(r) for r in h.model.requests), 'stopped queued start reached the model'
            h.refused('/v1/offline/start', {**ids_c, 'text': 'turn 5 marker', 'tool_binding': m.binding(5)},
                      'OPENBOX_CANCELLED_BEFORE_DISPATCH')
            assert st['threads']['stall-chat'] == sid
            # repeated Stop is idempotent; the cancelled run ID cannot be started again
            again, _ = timed_stop(h, ids_a)
            assert again == result_a, again
            # Stop records are bound to their chat: queued, cancelled-in-recovery
            # and never-seen run IDs all refuse a foreign chat (no replayed success)
            ghost = {'chat_id': 'ghost-chat', 'run_id': '6' * 32}
            tomb, _ = timed_stop(h, ghost)
            assert tomb == {'schema': 'openbox.offline.cancel.v1', 'status': 'cancelled',
                            'cleanup': 'not_applicable', 'effects': 'unchanged'}, tomb
            for rid in (ids_c['run_id'], ids_a['run_id'], ghost['run_id']):
                foreign, _ = timed_stop(h, {'chat_id': 'intruder-chat', 'run_id': rid})
                assert 'refused' in foreign and 'run identity conflict' in foreign['refused'], (rid, foreign)
                h.refused('/v1/offline/start', {'chat_id': 'intruder-chat', 'run_id': rid, 'text': 'turn 42 marker',
                                                'tool_binding': m.binding(7)}, 'run identity conflict')
            same, _ = timed_stop(h, ghost)
            assert same == tomb, same
            out['foreign_chat_stop'] = 'refused_for_queued_cancelled_and_unseen'

            h.refused('/v1/offline/start', {**ids_a, 'text': 'turn 3 marker', 'tool_binding': m.binding(3)},
                      'OPENBOX_CANCELLED_BEFORE_DISPATCH')
            # B stays stopped with an uncertain outcome; nothing re-dispatches
            assert h.post('/v1/offline/poll', ids_b)['state'] == 'unknown'
            # 3. the chat still recovers afterwards with a new run, same native session
            start4, _, _, _ = h.turn('stall-chat', 4, 'allow', m.binding(4))
            assert start4['thread_id'] == sid
            out['recovers_after_stop'] = True
            # 0d (cont.): A's Stop released admission; the disconnected start F ran
            # on its own task. Same-run replay returns it; Stop reaches it.
            deadline = time.monotonic() + 60
            run_f = None
            while time.monotonic() < deadline:
                run_f = h.saved()['runs'].get(ids_f['run_id'])
                if run_f and run_f['state'] in ('running', 'approval', 'completed'):
                    break
                time.sleep(0.2)
            assert run_f, 'disconnected start never ran'
            replay = h.post('/v1/offline/start', {**ids_f, 'text': 'turn 10 marker', 'tool_binding': m.binding(10)})
            assert replay['run_id'] == ids_f['run_id'] and replay['thread_id'] == run_f['thread_id'], replay
            assert any('turn 10 marker' in m.wire_text(r) for r in h.model.requests), 'disconnected start did not dispatch'
            stop_f, took_f = timed_stop(h, ids_f)
            if stop_f.get('status') == 'cancelled':
                h.no_more_requests_for('turn 10 marker')
            assert took_f < STOP_DEADLINE and stop_f.get('status') in ('cancelled', 'already_terminal'), stop_f
            out['disconnected_runs_to_completion'] = {'replayed': True, 'stop': stop_f}
            for text in ('turn 3 marker', 'turn 5 marker', 'turn 8 marker', 'turn 9 marker'):
                h.forbid(text)  # stopped before dispatch (A, C, D, E)
            out['refused_texts_never_sent'] = h.assert_refusals_never_reached_model()
        finally:
            h.close()
    return out


def descendants(root):
    ps = subprocess.run(['/bin/ps', '-axo', 'pid=,ppid=,command='], capture_output=True, text=True, check=True).stdout
    rows = [line.split(None, 2) for line in ps.splitlines()]
    rows = [(int(r[0]), int(r[1]), r[2] if len(r) > 2 else '') for r in rows if len(r) >= 2]
    found, frontier = {}, {root}
    while frontier:
        nxt = {pid for pid, ppid, _ in rows if ppid in frontier and pid not in found}
        for pid, _, cmd in rows:
            if pid in frontier:
                found[pid] = cmd
        frontier = nxt
    return found


def codex_official_online(host_pid, argv, profile):
    """Codex official chat is an online capability check (owner decision A).

    The Host starts the Codex official-chat adapter under its own Seatbelt
    profile, and macOS refuses a second sandbox inside an outer one, so this
    case cannot keep the outer network-deny profile the other cases use. It
    runs with network allowed, sends no prompt and signs in to nothing, and
    records what the pinned Codex reached by itself at startup."""
    tree = descendants(host_pid)
    adapters = [c for c in tree.values() if 'codex-acp' in c]
    assert adapters and all(str(m.ASSETS) in c for c in adapters), tree
    loopback = ('127.0.0.1:', '[::1]:', 'localhost:', '*:')
    external, raw = set(), []
    # Watch the Host's process tree for 8 s: the pinned Codex connects out a
    # moment after the adapter is up.
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        pids = ','.join(map(str, descendants(host_pid)))
        lsof = subprocess.run(['/usr/sbin/lsof', '-nP', '-a', '-i', '-p', pids],
                              capture_output=True, text=True)
        assert lsof.returncode in (0, 1), lsof.stderr
        for line in lsof.stdout.splitlines()[1:]:
            name = line.split()[-2] if line.endswith(')') else line.split()[-1]
            ends = name.split('->')[1:]
            outside = [e for e in ends if not e.startswith(loopback)]
            if outside:
                external.update(e.rsplit(':', 1)[0] for e in outside)
                cmd, pid = line.split()[:2]
                entry = f'{cmd} {pid} {name} {line.split()[-1] if line.endswith(")") else ""}'.strip()
                if entry not in raw:
                    raw.append(entry)
        time.sleep(0.25)
    external = sorted(external)
    # Control: under an outer profile the same Host cannot start, because its
    # own sandbox_apply for the adapter is refused there. This is the reason
    # the case runs online.
    with tempfile.TemporaryDirectory(prefix='pupu-cold-nested-') as tmp:
        nested_root = Path(tmp) / 'official'
        nested_root.mkdir(mode=0o700)
        nested = argv[:]
        nested[3] = str(nested_root)
        run = subprocess.run(['/usr/bin/sandbox-exec', '-p', profile] + nested,
                             capture_output=True, text=True, timeout=60, start_new_session=True)
        assert run.returncode != 0 and not run.stdout.strip(), (run.returncode, run.stdout[:200])
        assert 'ACP stdout closed' in run.stderr, run.stderr[:500]
    return {'network': 'allowed (online capability check, no prompt, no sign-in)',
            'adapter_processes': len(adapters), 'external_endpoints_at_startup': external,
            'startup_network_raw': raw,
            'outer_seatbelt_refused': True}


def capability(engine):
    """Instance capability matches what each Host mode admits."""
    results = {}
    with tempfile.TemporaryDirectory(prefix='pupu-cold-cap-') as tmp:
        h = m.Harness(engine, tmp)
        try:
            # Default-off switch: without the opt-in flag the instance does not
            # advertise cold recovery and refuses it before any prompt.
            h.cold_resume = False
            h.launch()
            caps = h.post('/v1/offline/capabilities', {})
            assert caps['pupu_tools_cold_resume'] == 0, caps
            results['pupu_chat_default'] = 0
            start1, _, _, _ = h.turn('switch-chat', 1, 'allow', m.binding(1))
            h.stop()
            h.launch()
            h.refused('/v1/offline/start', {'chat_id': 'switch-chat', 'run_id': '2' * 32, 'text': 'turn 2 marker',
                                            'tool_binding': m.binding(2)}, 'OPENBOX_TOOL_SESSION_RESTART_REQUIRED')
            results['cold_refused_when_off'] = True
            h.stop()
            h.cold_resume = True
            h.launch()
            caps = h.post('/v1/offline/capabilities', {})
            assert caps['pupu_tools_cold_resume'] == 1, caps
            results['pupu_chat_opt_in'] = 1
            start3, _, _, _ = h.turn('switch-chat', 3, 'allow', m.binding(3))
            assert start3['thread_id'] == start1['thread_id']
            results['cold_recovers_when_on'] = True
            results['refused_texts_never_sent'] = h.assert_refusals_never_reached_model()
        finally:
            h.close()
    with tempfile.TemporaryDirectory(prefix='pupu-cold-official-') as tmp:
        root = Path(tmp) / 'official'
        root.mkdir(mode=0o700)
        profile = '(version 1)(allow default)(deny network*)(allow network-outbound (remote ip "localhost:*"))(allow network-inbound (local ip "localhost:*"))'
        host_argv = [str(m.HOST), '--official-chat-acp', engine, str(root),
                     str(m.ASSETS), str(m.NODE) if engine == 'codex' else '-', '--chat-capabilities']
        # Codex official chat runs online (see codex_official_online); Claude
        # official chat is not wrapped by the Host and keeps the outer
        # network-deny profile, like every other case here.
        argv = host_argv if engine == 'codex' else ['/usr/bin/sandbox-exec', '-p', profile] + host_argv
        host = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            line = host.stdout.readline()
            if not line:
                raise RuntimeError('official host startup failed: ' + host.stderr.read()[:1000])
            boot = json.loads(line)
            h = m.Harness.__new__(m.Harness)
            h.boot, h.model = boot, type('NoModel', (), {'requests': []})()
            caps = h.post('/v1/offline/capabilities', {})
            assert caps['pupu_tools_cold_resume'] == 0, caps
            results['official_chat'] = caps['pupu_tools_cold_resume']
            if engine == 'codex':
                results['official_chat_online'] = codex_official_online(host.pid, host_argv, profile)
                assert h.model.requests == [], 'no prompt'
        finally:
            os.killpg(host.pid, signal.SIGTERM)
            try:
                host.wait(timeout=15)
            except subprocess.TimeoutExpired:
                os.killpg(host.pid, signal.SIGKILL)
                host.wait(timeout=5)
    one_shot = json.loads(subprocess.run([str(m.HOST), '--offline-capabilities'], capture_output=True, text=True, check=True).stdout)
    results['one_shot_binary'] = one_shot['pupu_tools_cold_resume']
    return results



if __name__ == '__main__':
    failed = False
    for engine in ENGINES:
        for name, fn in (('capability', capability), ('stop', stop_matrix)):
            try:
                print(json.dumps({'engine': engine, 'case': name, 'result': 'PASS', **fn(engine)}), flush=True)
            except Exception as e:
                failed = True
                print(json.dumps({'engine': engine, 'case': name, 'result': 'FAIL', 'error': f'{type(e).__name__}: {e}'[:2000]}), flush=True)
    sys.exit(1 if failed else 0)
