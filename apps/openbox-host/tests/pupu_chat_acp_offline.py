"""Pinned real ACP/CLI with scripted loopback-only model; no vendor credentials."""
import hashlib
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

REPO=Path(__file__).resolve().parents[3]
ASSETS=Path(os.environ.get('OPENBOX_TEST_ASSETS','/private/tmp/openbox-c2-artifacts'))
NODE=Path(os.environ.get('OPENBOX_TEST_NODE','/Users/red/.nvm/versions/node/v24.18.0/bin/node'))
BINARY=Path(sys.argv[1]).resolve()
OPEN=build_opener(ProxyHandler({}))

def factory(engine):
    path=REPO/'apps/openbox-offline-fixture'/f'{engine}_acp.py'
    spec=importlib.util.spec_from_file_location(engine+'_model_fixture',path)
    mod=importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
    return mod

def run(engine):
    with tempfile.TemporaryDirectory(prefix='pupu-chat-acp-test-') as temp:
        root=Path(temp); fixture_root=root/'fixture'; fixture_root.mkdir(mode=0o700)
        state=root/'state';state.mkdir(mode=0o700)
        module=factory(engine)
        assets=ASSETS/'claude-v0.113.0' if engine=='claude' else ASSETS
        model,_,_=module.create(fixture_root,assets,'mcp__pupu_callable__sha256_bytes',tool_contract='host_mcp')
        threading.Thread(target=model.serve_forever,daemon=True).start()
        host=subprocess.Popen([str(BINARY),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
        try:
            line=host.stdout.readline()
            if not line: raise RuntimeError('host startup failed: '+host.stderr.read()[:500])
            boot=json.loads(line)
            def post(path,body):
                request=Request(boot['endpoint']+path,data=json.dumps(body).encode(),headers={'Authorization':'Bearer '+boot['token'],'Content-Type':'application/json'},method='POST')
                try:
                    with OPEN.open(request,timeout=15) as response: return json.load(response)
                except HTTPError as error: raise RuntimeError(f'{path}: HTTP {error.code} '+error.read().decode()[:300])
            prior_approval = None
            def turn(chat,rid,selected,decision=None,skill=None):
                nonlocal prior_approval
                body={'chat_id':chat,'run_id':rid,'text':'Run the offline deterministic test tool.'}
                if selected: body['tool_id']='sha256_bytes'
                if skill: body['skill_snapshot']=skill
                post('/v1/offline/start',body)
                binding={'chat_id':chat,'run_id':rid}; sent=False
                deadline=time.monotonic()+45
                while time.monotonic()<deadline:
                    snapshot=post('/v1/offline/poll',binding)
                    if snapshot['approval']:
                        assert selected and not sent
                        if prior_approval:
                            try: post('/v1/offline/respond',{**binding,'approval_id':prior_approval,'decision':'allow'})
                            except RuntimeError as error: assert 'HTTP 400' in str(error)
                            else: raise AssertionError('stale approval accepted')
                        prior_approval=snapshot['approval']['id']
                        post('/v1/offline/respond',{**binding,'approval_id':prior_approval,'decision':decision});sent=True
                    if snapshot['state'] in ('completed','failed','unknown'):
                        assert snapshot['state']=='completed',snapshot
                        assert sent==selected,(snapshot,sent,selected)
                        if not selected:
                            assert snapshot['receipt'] is None and snapshot['approval_history']==[]
                            if skill: assert snapshot['text']=='Read-only skill received',snapshot
                            else: assert snapshot['text'] != 'Read-only skill received' 
                        elif decision=='allow':
                            receipt=snapshot['receipt']; h=snapshot['approval_history']
                            assert len(h)==1 and h[0]['decision']=='allow' and h[0]['receipt']==receipt
                            assert receipt['digest']=='ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
                        else:
                            assert len(snapshot['approval_history'])==1 and snapshot['approval_history'][0]['decision']=='deny' and snapshot['receipt'] is None
                        return {'case':'unselected' if not selected else decision,'state':snapshot['state'],'history_count':len(snapshot['approval_history']),'receipt':snapshot['receipt'] is not None}
                    time.sleep(.05)
                raise TimeoutError(f'{engine} {decision} last {snapshot}')
            marker='PUPU_QA_READONLY_SKILL_v1'
            body=marker+'\x01'*(65536-len(marker))
            assert len(body.encode('utf-8'))==65536 and len(json.dumps(body)) > 6*65000
            skill={'identity':{'source':'skillpack','source_id':'skillpack.qa','name':'Read-only QA'},'inventory_revision':'sha256:'+'1'*64,'skill_revision':'sha256:'+'2'*64,'body_sha256':hashlib.sha256(body.encode()).hexdigest(),'body':body}
            invalid={**skill,'body_sha256':'0'*64}
            try: post('/v1/offline/start',{'chat_id':'invalid','run_id':'7'*32,'text':'hello','skill_snapshot':invalid})
            except RuntimeError as error: assert 'HTTP 400' in str(error)
            else: raise AssertionError('invalid digest accepted')
            oversized_body=body+'x'
            oversized={**skill,'body':oversized_body,'body_sha256':hashlib.sha256(oversized_body.encode()).hexdigest()}
            try: post('/v1/offline/start',{'chat_id':'invalid','run_id':'a'*32,'text':'hello','skill_snapshot':oversized})
            except RuntimeError as error: assert 'HTTP 400' in str(error)
            else: raise AssertionError('oversized decoded skill accepted')
            try: post('/v1/offline/poll',{'chat_id':'invalid','run_id':'a'*32,'extra':'x'*20000})
            except RuntimeError as error: assert 'HTTP 413' in str(error),str(error)
            else: raise AssertionError('non-start route body limit raised')
            bad={**skill,'unexpected':True}
            try: post('/v1/offline/start',{'chat_id':'invalid','run_id':'8'*32,'text':'hello','skill_snapshot':bad})
            except RuntimeError as error: assert 'HTTP 400' in str(error) or 'HTTP 422' in str(error)
            else: raise AssertionError('extra skill field accepted')
            cases=[turn('unselected','1'*32,False),turn('unselected','9'*32,False,skill=skill),turn('selected','2'*32,True,'allow'),turn('selected','3'*32,True,'deny')]
            assert body not in (state/'state.json').read_text()
            replay_skill={'chat_id':'unselected','run_id':'9'*32,'text':'Run the offline deterministic test tool.','skill_snapshot':skill}
            assert post('/v1/offline/start',replay_skill)['run_id']=='9'*32
            changed={**skill,'skill_revision':'sha256:'+'3'*64}
            try: post('/v1/offline/start',{**replay_skill,'skill_snapshot':changed})
            except RuntimeError as error: assert 'HTTP 400' in str(error)
            else: raise AssertionError('different skill revision accepted on same run')
            replay=post('/v1/offline/start',{'chat_id':'selected','run_id':'2'*32,'text':'Run the offline deterministic test tool.','tool_id':'sha256_bytes'})
            assert replay['run_id']=='2'*32
            try: post('/v1/offline/start',{'chat_id':'selected','run_id':'4'*32,'text':'new turn'})
            except RuntimeError as error: assert 'HTTP 400' in str(error)
            else: raise AssertionError('session tool change accepted')
            os.killpg(host.pid,signal.SIGTERM);host.wait(timeout=10)
            host=subprocess.Popen([str(BINARY),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
            line=host.stdout.readline()
            if not line: raise RuntimeError('restart failed: '+host.stderr.read()[:500])
            boot=json.loads(line)
            recovered=post('/v1/offline/poll',{'chat_id':'selected','run_id':'2'*32})
            assert recovered['state']=='completed' and recovered['receipt']['digest']=='ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
            prior_approval = None
            cases.append(turn('selected','5'*32,True,'allow'))
            pending={'chat_id':'selected','run_id':'6'*32}
            post('/v1/offline/start',{**pending,'text':'Run the offline deterministic test tool.','tool_id':'sha256_bytes'})
            deadline=time.monotonic()+40
            while time.monotonic()<deadline:
                current=post('/v1/offline/poll',pending)
                if current['approval']: break
                assert current['state'] not in ('unknown','failed','completed'),current
                time.sleep(.05)
            else: raise TimeoutError('pending approval not observed')
            stale=current['approval']['id']
            os.killpg(host.pid,signal.SIGTERM);host.wait(timeout=10)
            host=subprocess.Popen([str(BINARY),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
            line=host.stdout.readline()
            if not line: raise RuntimeError('pending restart failed: '+host.stderr.read()[:500])
            boot=json.loads(line)
            recovered=post('/v1/offline/poll',pending)
            assert recovered['state']=='unknown' and recovered['approval'] is None and recovered['receipt'] is None
            try: post('/v1/offline/respond',{**pending,'approval_id':stale,'decision':'allow'})
            except RuntimeError as error: assert 'HTTP 400' in str(error)
            else: raise AssertionError('pre-restart approval accepted')
            return {'engine':engine,'cases':cases,'restart_receipt':'preserved','pending_restart':'unknown_and_fenced'}
        finally:
            os.killpg(host.pid,signal.SIGTERM)
            try: host.wait(timeout=10)
            except subprocess.TimeoutExpired: os.killpg(host.pid,signal.SIGKILL);host.wait(timeout=5)
            model.shutdown();model.server_close()

failed=False
for engine in ('codex','claude'):
    try: print(json.dumps(run(engine)),flush=True)
    except Exception as error:
        failed=True;print(json.dumps({'engine':engine,'error':repr(error)[:500]}),flush=True)
if failed: sys.exit(1)
