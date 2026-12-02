"""Pinned ACP + local model + exact Host generic broker + stub executor.

Protocol fixture only: no Unchain, vendor service or user credentials.
"""
import importlib.util, json, os, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.request import Request, ProxyHandler, build_opener
REPO=Path(__file__).resolve().parents[3];ASSETS=Path(os.environ.get('OPENBOX_TEST_ASSETS','/private/tmp/openbox-c2-artifacts'));NODE=Path(os.environ.get('OPENBOX_TEST_NODE','/Users/red/.nvm/versions/node/v24.18.0/bin/node'));BINARY=Path(sys.argv[1]).resolve();OPEN=build_opener(ProxyHandler({}))

def run(engine, decision):
    with tempfile.TemporaryDirectory(prefix='pupu-generic-host-') as tmp:
        root=Path(tmp);fixture=root/'fixture';fixture.mkdir(mode=0o700);state=root/'state';state.mkdir(mode=0o700)
        spec=importlib.util.spec_from_file_location('fixture',REPO/'apps/openbox-offline-fixture'/f'{engine}_acp.py');module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
        model,_,_=module.create(fixture, ASSETS/'claude-v0.113.0' if engine=='claude' else ASSETS,'mcp__pupu_tools__read_fixture',tool_contract='pupu_tools',tool_arguments={'text':'abc'});threading.Thread(target=model.serve_forever,daemon=True).start()
        host=subprocess.Popen([str(BINARY),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
        try:
            line=host.stdout.readline()
            if not line: raise RuntimeError('host startup failed: '+host.stderr.read()[:500])
            boot=json.loads(line)
            def post(path,body):
                req=Request(boot['endpoint']+path,data=json.dumps(body).encode(),headers={'Authorization':'Bearer '+boot['token'],'Content-Type':'application/json'},method='POST')
                with OPEN.open(req,timeout=15) as response:return json.load(response)
            bind={'chat_id':'fixture','run_id':'2'*32}; descriptor={'name':'read_fixture','description':'local test','inputSchema':{'type':'object'},'toolkit_id':'fixture'};tool_binding={'schema':'openbox.tools.binding.v1','binding_id':'bind','revision':'a'*64,'tools':[descriptor]}
            post('/v1/offline/start',{**bind,'text':'Run local fixture','tool_binding':tool_binding})
            claim=None; sent=False;answered=False;deadline=time.monotonic()+60
            while time.monotonic()<deadline:
                if claim is None:
                    claim=post('/v1/offline/tools/claim',bind)['claim']
                    if claim:
                        assert claim['name']=='read_fixture' and claim['arguments']=={'text':'abc'},claim
                        post('/v1/offline/tools/update',{**bind,'claim_id':claim['claim_id'],'kind':'interaction','interaction':{'id':'test-approval','tool':'read_fixture','arguments':claim['arguments'],'interact_type':'code_diff','interact_config':{'fixture':True}}})
                snap=post('/v1/offline/poll',bind)
                if snap.get('approval') and not sent:
                    assert snap['approval']['interact_type']=='code_diff' and snap['approval']['interact_config']=={'fixture':True}
                    post('/v1/offline/respond',{**bind,'approval_id':'test-approval','decision':decision});sent=True
                if sent and not answered:
                    answer=post('/v1/offline/tools/decision',{**bind,'claim_id':claim['claim_id'],'interaction_id':'test-approval'})['decision']
                    if answer:
                        assert answer==decision
                        receipt={'schema':'openbox.tool.receipt.v1','chat_id':bind['chat_id'],'operation_id':bind['run_id'],'call_id':claim['call_id'],'binding_id':'bind','descriptor_digest':'a'*64,'toolkit_id':'fixture','tool_name':'read_fixture','arguments_sha256':'b'*64,'result_sha256':'c'*64,'status':'completed' if answer=='allow' else 'failed','result':{'answer':answer}}
                        post('/v1/offline/tools/update',{**bind,'claim_id':claim['claim_id'],'kind':'result','result':{'content':[{'type':'text','text':answer}],'isError':answer!='allow','receipt':receipt}});answered=True
                if snap['state'] in ('completed','failed','unknown'):
                    assert snap['state']=='completed' and answered,snap
                    assert snap['approval_history'][0]['decision']==decision and len(snap['tool_history'])==1,snap
                    return {'engine':engine,'decision':decision,'state':snap['state'],'tool_history':len(snap['tool_history'])}
                time.sleep(.05)
            raise TimeoutError(str(snap))
        finally:
            os.killpg(host.pid,signal.SIGTERM)
            try:host.wait(timeout=10)
            except subprocess.TimeoutExpired:os.killpg(host.pid,signal.SIGKILL);host.wait(timeout=5)
            model.shutdown();model.server_close()
for engine in ('codex','claude'):
    for decision in ('allow','deny'):print(json.dumps(run(engine,decision)),flush=True)
