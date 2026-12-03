"""Real pinned ACP/CLI, isolated state, local model; no Unchain/vendor requests."""
import importlib.util, json, os, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.request import Request, ProxyHandler, build_opener
from urllib.error import HTTPError
ROOT=Path(__file__).resolve().parents[3]
ASSETS=Path(os.environ.get('OPENBOX_TEST_ASSETS','/private/tmp/openbox-helper-qa-assets'))
NODE=Path(os.environ.get('OPENBOX_TEST_NODE','/Users/red/.nvm/versions/node/v24.18.0/bin/node'))
HOST=Path(sys.argv[1]).resolve(); HTTP=build_opener(ProxyHandler({}))

def run(engine):
    with tempfile.TemporaryDirectory(prefix='pupu-cold-') as tmp:
        root=Path(tmp); fixture=root/'fixture'; fixture.mkdir(mode=0o700); state=root/'state'; state.mkdir(mode=0o700)
        spec=importlib.util.spec_from_file_location('fixture',ROOT/'apps/openbox-offline-fixture'/f'{engine}_acp.py'); mod=importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
        model,_,_=mod.create(fixture,ASSETS/'claude-v0.113.0' if engine=='claude' else ASSETS,'mcp__pupu_tools__read_fixture',tool_contract='pupu_tools',tool_arguments={'text':'abc'})
        threading.Thread(target=model.serve_forever,daemon=True).start()
        host=None; boot=None
        def launch():
            nonlocal host,boot
            host=subprocess.Popen([str(HOST),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port),'--pupu-tools-cold-resume'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
            line=host.stdout.readline()
            if not line:raise RuntimeError('host startup '+host.stderr.read()[:1000])
            boot=json.loads(line)
        def stop():
            nonlocal host
            os.killpg(host.pid,signal.SIGTERM)
            try:host.wait(timeout=10)
            except subprocess.TimeoutExpired:os.killpg(host.pid,signal.SIGKILL);host.wait(timeout=5)
            host=None
        def post(path,data):
            req=Request(boot['endpoint']+path,data=json.dumps(data).encode(),headers={'Authorization':'Bearer '+boot['token'],'Content-Type':'application/json'},method='POST')
            with HTTP.open(req,timeout=30) as r:return json.load(r)
        def rejected(path,data):
            try:post(path,data)
            except HTTPError as e:assert e.code in (400,422), e.code
            else:raise AssertionError('unexpected acceptance '+path)
        def binding(n,scope='d'*64):
            return {'schema':'openbox.tools.binding.v2','binding_id':f'bind{n}','revision':'a'*64,'scope_digest':scope,'tools':[{'name':'read_fixture','description':'local test','inputSchema':{'type':'object'},'toolkit_id':'fixture'}]}
        try:
            launch(); sids=[]; prior=None
            for n in (1,2):
                runid=str(n)*32; ids={'chat_id':'cold-chat','run_id':runid}; b=binding(n)
                if n==2:
                    rejected('/v1/offline/start',{**ids,'text':'turn 2 marker','tool_binding':binding(n,'e'*64)})
                start=post('/v1/offline/start',{**ids,'text':f'turn {n} marker','tool_binding':b});sids.append(start['thread_id'])
                claim=None; answered=False; deadline=time.monotonic()+75
                while time.monotonic()<deadline:
                    snap=post('/v1/offline/poll',ids)
                    if claim is None:
                        claim=post('/v1/offline/tools/claim',ids)['claim']
                        if claim:
                            post('/v1/offline/tools/update',{**ids,'claim_id':claim['claim_id'],'kind':'interaction','interaction':{'id':f'approval{n}','tool':'read_fixture','arguments':claim['arguments'],'interact_type':'confirmation','interact_config':{}}})
                    if claim and snap.get('approval') and not answered:
                        post('/v1/offline/respond',{**ids,'approval_id':f'approval{n}','decision':'allow' if n==1 else 'deny'})
                        decision=post('/v1/offline/tools/decision',{**ids,'claim_id':claim['claim_id'],'interaction_id':f'approval{n}'})['decision'];assert decision == ('allow' if n==1 else 'deny')
                        receipt={'schema':'openbox.tool.receipt.v1','chat_id':ids['chat_id'],'operation_id':runid,'call_id':claim['call_id'],'binding_id':b['binding_id'],'descriptor_digest':b['revision'],'toolkit_id':'fixture','tool_name':'read_fixture','arguments_sha256':'b'*64,'result_sha256':'c'*64,'status':'completed' if n==1 else 'failed','result':{'turn':n}}
                        post('/v1/offline/tools/update',{**ids,'claim_id':claim['claim_id'],'kind':'result','result':{'content':[{'type':'text','text':f'result {n}'}],'isError':n!=1,'receipt':receipt}});answered=True
                    if snap['state'] in ('completed','failed','unknown'):break
                    time.sleep(.05)
                assert snap['state']=='completed' and answered,snap
                if n==1:
                    prior=snap; stop();launch()
                    restored=post('/v1/offline/poll',ids)
                    assert restored['state']=='completed' and restored['tool_history']==prior['tool_history'],restored
                    rejected('/v1/offline/respond',{**ids,'approval_id':'approval1','decision':'deny'})
            assert sids[0]==sids[1],sids
            print(json.dumps({'engine':engine,'native_session_same':True,'scope_mismatch':'rejected','old_receipt':'preserved','new_approval':'denied'}),flush=True)
        finally:
            if host:stop()
            model.shutdown();model.server_close()
for engine in ('codex','claude'):run(engine)
