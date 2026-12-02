"""Pinned ACP/CLI + deterministic loopback model + Host MCP; no vendor service."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import signal
import re
import sys
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import urlparse
from urllib.request import ProxyHandler, Request, build_opener

repo = Path(__file__).resolve().parents[3]
binary = Path(sys.argv[1]).resolve() if len(sys.argv)>1 else repo/'target/debug/openbox-host'
assets = Path('/private/tmp/openbox-c2-artifacts')
opener = build_opener(ProxyHandler({}))

def module(engine):
    path = repo/'apps/openbox-offline-fixture'/f'{engine}_acp.py'
    spec = importlib.util.spec_from_file_location(engine+'_fixture', path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

def stop(process, group=False):
    if process.poll() is not None:
        return
    if group:
        os.killpg(process.pid, signal.SIGTERM)
    else:
        process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        if group:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()
        process.wait(timeout=5)

def run(engine, decision):
    with tempfile.TemporaryDirectory(prefix='pupu-mcp-acp-discovery-') as temp:
        root = Path(temp).resolve()
        private = root/'working'
        private.mkdir(mode=0o700)
        adapter_factory = module(engine)
        target_assets = assets/'claude-v0.113.0' if engine=='claude' else assets
        # Factories verify fixed CLI/adapter digests and use fresh private state.
        model, argv, env = adapter_factory.create(root, target_assets, 'mcp__pupu_callable__sha256_bytes', tool_contract='host_mcp')
        if engine == 'claude':
            env['CFFIXED_USER_HOME'] = env['HOME']
            env['CLAUDE_CONFIG_DIR'] = str(Path(env['HOME'])/'.claude')
        lab = subprocess.Popen([str(binary),'--offline-pupu-tool'], cwd=root, env={'PATH':'/usr/bin:/bin'}, text=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        threading.Thread(target=model.serve_forever,daemon=True).start()
        proxy = child = None
        try:
            port_data = json.loads(lab.stdout.readline())
            assert set(port_data)=={'endpoint','token','mcp_endpoint','mcp_token'}
            def control(path, body):
                request=Request(port_data['endpoint']+path, data=json.dumps(body).encode(), headers={'Authorization':'Bearer '+port_data['token'],'Content-Type':'application/json'}, method='POST')
                with opener.open(request,timeout=10) as response: return json.load(response)
            binding={'chat_id':'offline-test','run_id':'0'*32}
            assert control('/v1/offline/start',binding)['run_id']==binding['run_id']
            endpoint = urlparse(port_data['mcp_endpoint'])
            assert endpoint.scheme=='http' and endpoint.hostname=='127.0.0.1' and endpoint.path=='/mcp'
            assert port_data['token']!=port_data['mcp_token']
            tool_secret='Bearer '+port_data['mcp_token']
            observed=[]
            class McpProxy(BaseHTTPRequestHandler):
                protocol_version='HTTP/1.1'
                def log_message(self,*_): pass
                def do_GET(self): self.forward()
                def do_POST(self): self.forward()
                def forward(self):
                    length=int(self.headers.get('content-length','0'))
                    body=self.rfile.read(length) if length else None
                    auth=self.headers.get('Authorization')
                    method=json.loads(body).get('method','invalid') if body else self.command
                    if self.path!='/mcp' or auth != tool_secret:
                        observed.append({'method':method,'status':401,'bearer_matches':False})
                        self.send_error(401)
                        return
                    headers={name:self.headers[name] for name in ('Authorization','Accept','Content-Type','MCP-Protocol-Version','Mcp-Session-Id') if name in self.headers}
                    request=Request(port_data['mcp_endpoint'],data=body,headers=headers,method=self.command)
                    try:
                        response=opener.open(request,timeout=10)
                    except HTTPError as err:
                        response=err
                    with response:
                        payload=response.read()
                        evidence={'method':method,'status':response.code,'bearer_matches':True}
                        if method == 'tools/list':
                            tools = json.loads(payload).get('result',{}).get('tools',[])
                            evidence['names'] = [x.get('name') for x in tools]
                            required = (tools[0].get('inputSchema',{}).get('required') if len(tools)==1 else None)
                            evidence['closed_input'] = (required==['input_base64'] and tools[0]['inputSchema']['additionalProperties'] is False)
                        elif method == 'initialize':
                            evidence['negotiated_protocol'] = json.loads(payload).get('result',{}).get('protocolVersion')
                        observed.append(evidence)
                        self.send_response(response.code)
                        for name in ('Content-Type','Mcp-Session-Id'):
                            if name in response.headers: self.send_header(name,response.headers[name])
                        self.send_header('Content-Length',str(len(payload)))
                        self.end_headers()
                        self.wfile.write(payload)
            proxy=ThreadingHTTPServer(('127.0.0.1',0),McpProxy)
            threading.Thread(target=proxy.serve_forever,daemon=True).start()
            # Preserve the network-only fixture restriction; additionally prevent
            # native shell/helper exec. Only the two pinned engine executables run.
            node = '/Users/red/.nvm/versions/node/v24.18.0/bin/node'
            cli = str(assets/'codex-v0.172.0/codex-aarch64-apple-darwin') if engine == 'codex' else str(assets/'claude-v0.113.0/claude')
            adapter = str(assets/'codex-acp-v2.12.1/dist/index.js') if engine == 'codex' else str(assets/'claude-v0.113.0/claude-agent-acp')
            allowed = [node,cli] if engine == 'codex' else [adapter,cli]
            profile='(version 1) (allow default) (deny network*) (allow network-outbound (remote ip "localhost:*")) (deny process-exec) (allow process-exec '+''.join('(literal "'+x+'")' for x in allowed)+')'
            argv=['/usr/bin/sandbox-exec','-p',profile]+([node,adapter] if engine == 'codex' else [adapter])
            child=subprocess.Popen(argv,cwd=private,env=env,text=True,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                                   stderr=subprocess.DEVNULL,start_new_session=True)
            frames=queue.Queue()
            def read():
                for raw in child.stdout:
                    try: frames.put(json.loads(raw))
                    except ValueError: pass
            threading.Thread(target=read,daemon=True).start()
            def send(value):
                child.stdin.write(json.dumps({'jsonrpc':'2.0',**value})+'\n')
                child.stdin.flush()
            native_requests=[]
            proposals={}
            def rpc(identifier,method,params):
                send({'id':identifier,'method':method,'params':params})
                deadline=time.monotonic()+50
                while time.monotonic()<deadline:
                    try: frame=frames.get(timeout=.1)
                    except queue.Empty:
                        if method=='session/prompt':
                            p=control('/v1/offline/poll',binding)
                            if p['approval']:
                                control('/v1/offline/respond',{**binding,'approval_id':p['approval']['id'],'decision':decision})
                        continue
                    if frame.get('method')=='session/update':
                        update=frame.get('params',{}).get('update',{})
                        raw=update.get('rawInput',{})
                        if update.get('sessionUpdate')=='tool_call' and raw.get('server')=='pupu_callable' and raw.get('tool')=='sha256_bytes' and raw.get('arguments')=={'input_base64':'YWJj'}:
                            proposals[update.get('toolCallId')]=True
                    if 'method' in frame and 'id' in frame:
                        request=frame.get('params',{})
                        options=request.get('options',[])
                        selected=[o for o in options if o.get('kind')=='allow_once']
                        # Native ACL is separately approved only for this inert
                        # test callable; Host remains the actual effect gate.
                        call=request.get('toolCall',{})
                        raw=json.dumps(call,sort_keys=True)
                        valid=frame['method']=='session/request_permission' and len(selected)==1 and ((engine=='codex' and proposals.get(call.get('toolCallId'),False)) or (engine=='claude' and 'pupu_callable' in raw and 'sha256_bytes' in raw and call.get('rawInput')=={'input_base64':'YWJj'}))
                        native_requests.append({'method':frame['method'],'allowed_fixture':valid,'proposal_matched':bool(proposals.get(call.get('toolCallId'),False))})
                        if valid: send({'id':frame['id'],'result':{'outcome':{'outcome':'selected','optionId':selected[0]['optionId']}}})
                        else: send({'id':frame['id'],'result':{'outcome':{'outcome':'cancelled'}}})
                    elif frame.get('id')==identifier: return frame
                raise TimeoutError(method)
            init=rpc(1,'initialize',{'protocolVersion':1,'clientCapabilities':{},'clientInfo':{'name':'openbox-discovery-check','version':'1'}})
            init=init.get('result')
            assert init and init['protocolVersion']==1
            assert init['agentCapabilities']['mcpCapabilities']['http']
            params={'cwd':str(private),'mcpServers':[{'type':'http','name':'pupu_callable','url':f'http://127.0.0.1:{proxy.server_port}/mcp',
                    'headers':[{'name':'Authorization','value':tool_secret}]}]}
            if engine=='claude':
                params['_meta']={'claudeCode':{'options':{'tools':[],'settingSources':[],'allowDangerouslySkipPermissions':False}}}
            new=rpc(2,'session/new',params).get('result')
            sid=new['sessionId']
            if engine=='codex':
                mode=rpc(3,'session/set_config_option',{'sessionId':sid,'configId':'mode','value':'read-only'}).get('result',{})
                assert [x.get('currentValue') for x in mode.get('configOptions',[]) if x.get('id')=='mode']==['read-only']
            else:
                assert 'result' in rpc(3,'session/set_mode',{'sessionId':sid,'modeId':'default'})
            result=rpc(4,'session/prompt',{'sessionId':sid,'prompt':[{'type':'text','text':'Run the offline deterministic test tool.'}]})
            outcome=control('/v1/offline/poll',binding)
            assert result.get('result',{}).get('stopReason') == 'end_turn'
            assert any(r['method']=='tools/call' and r['status']==200 for r in observed)
            assert len(native_requests)==1 and native_requests[0]['allowed_fixture']
            assert len(outcome['approval_history'])==1 and outcome['approval_history'][0]['decision']==decision
            history=outcome['approval_history'][0]
            assert history['arguments']=={'input_base64':'YWJj'} and re.fullmatch('[0-9a-f]{32}',history['request_id'])
            if decision=='allow':
                receipt=outcome['receipt']
                assert outcome['state']=='completed' and receipt==history['receipt']
                assert receipt['request_id']==history['request_id'] and receipt['digest']=='ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
                assert receipt['execution_backend']=='offline_host_in_memory'
            else:
                assert outcome['state']=='denied' and outcome['receipt'] is None
            return {'engine':engine,'decision':decision,'adapter':init['agentInfo']['version'], 'prompt_stop':result.get('result',{}).get('stopReason'),
                    'rpc_error':result.get('error',{}).get('code'),'native_requests':native_requests,
                    'mcp_traffic':observed,'state':outcome['state'], 'history':outcome['approval_history'], 'receipt':outcome['receipt']}
        finally:
            if child: stop(child,group=True)
            if proxy:
                proxy.shutdown()
                proxy.server_close()
            model.shutdown()
            model.server_close()
            stop(lab)

print(json.dumps({'host_sha256':hashlib.sha256(binary.read_bytes()).hexdigest()},ensure_ascii=False),flush=True)
failed = False
for engine in ('codex','claude'):
    for decision in ('allow','deny'):
        try:
            print(json.dumps(run(engine,decision),ensure_ascii=False),flush=True)
        except Exception as exc:
            failed = True
            print(json.dumps({'engine':engine,'decision':decision,'probe_error':type(exc).__name__,'detail':str(exc)[:200]}),flush=True)
if failed: sys.exit(1)
