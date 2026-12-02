"""Pinned ACP + loopback model and strict generic MCP stub, no vendor calls.

This tests adapter wire shape only. It does not execute Unchain or prove the Host
broker path. Pass optional tool name and JSON object as argv 2 and 3.
"""
import importlib.util, json, os, queue, signal, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
ASSETS=Path(os.environ.get('OPENBOX_TEST_ASSETS','/private/tmp/openbox-c2-artifacts'))
NAME=sys.argv[1] if len(sys.argv)>1 else 'read_fixture'
ARGS=json.loads(sys.argv[2]) if len(sys.argv)>2 else {'text':'abc'}
if not NAME.replace('_','').replace('-','').isalnum() or not isinstance(ARGS,dict): raise ValueError('invalid fixture tool')

def run(engine):
    with tempfile.TemporaryDirectory(prefix='pupu-generic-acp-') as tmp:
        root=Path(tmp); working=root/'work';working.mkdir(mode=0o700)
        spec=importlib.util.spec_from_file_location('fixture',REPO/'apps/openbox-offline-fixture'/f'{engine}_acp.py');mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod)
        assets=ASSETS/'claude-v0.113.0' if engine=='claude' else ASSETS
        server,argv,env=mod.create(root,assets,'mcp__pupu_tools__'+NAME,tool_contract='pupu_tools',tool_arguments=ARGS)
        if engine=='claude': env['CFFIXED_USER_HOME']=env['HOME'];env['CLAUDE_CONFIG_DIR']=str(Path(env['HOME'])/'.claude')
        calls=[]
        class MCP(BaseHTTPRequestHandler):
            def log_message(self,*_): pass
            def do_POST(self):
                if self.path!='/mcp' or self.headers.get('Authorization')!='Bearer fixture-only': self.send_error(401);return
                req=json.loads(self.rfile.read(int(self.headers.get('content-length','0'))));method=req.get('method');rid=req.get('id')
                if method=='notifications/initialized': self.send_response(202);self.end_headers();return
                if method=='initialize': result={'protocolVersion':'2025-03-26','capabilities':{'tools':{}},'serverInfo':{'name':'fixture','version':'1'}}
                elif method=='tools/list': result={'tools':[{'name':NAME,'description':'local test callable','inputSchema':{'type':'object','additionalProperties':True}}]}
                elif method=='tools/call':
                    if req.get('params',{}).get('name')!=NAME or req.get('params',{}).get('arguments')!=ARGS: self.send_error(400);return
                    calls.append(req['params']);result={'content':[{'type':'text','text':'fixture result'}]}
                else: self.send_error(400);return
                data=json.dumps({'jsonrpc':'2.0','id':rid,'result':result}).encode();self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
        mcp=ThreadingHTTPServer(('127.0.0.1',0),MCP);threading.Thread(target=mcp.serve_forever,daemon=True).start();threading.Thread(target=server.serve_forever,daemon=True).start()
        child=subprocess.Popen(argv,cwd=working,env=env,text=True,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,start_new_session=True)
        frames=queue.Queue()
        def reader():
            for line in child.stdout:
                try:frames.put(json.loads(line))
                except ValueError:pass
        threading.Thread(target=reader,daemon=True).start()
        def send(x):child.stdin.write(json.dumps({'jsonrpc':'2.0',**x})+'\n');child.stdin.flush()
        proposals={};updates=[];requests=[]
        def rpc(i,method,params):
            send({'id':i,'method':method,'params':params});deadline=time.monotonic()+50
            while time.monotonic()<deadline:
                try:f=frames.get(timeout=.1)
                except queue.Empty:continue
                if f.get('method')=='session/update':
                    u=f.get('params',{}).get('update',{});updates.append(u)
                    if u.get('sessionUpdate')=='tool_call':proposals[u.get('toolCallId')]=u
                if 'method' in f and 'id' in f:
                    call=f.get('params',{}).get('toolCall',{});options=[x for x in f.get('params',{}).get('options',[]) if x.get('kind')=='allow_once'];raw=call.get('rawInput')
                    prior=proposals.get(call.get('toolCallId'),{}); native=prior.get('rawInput',{})
                    valid=f['method']=='session/request_permission' and len(options)==1 and ((engine=='codex' and native.get('server')=='pupu_tools' and native.get('tool')==NAME and native.get('arguments')==ARGS) or (engine=='claude' and call.get('title')=='pupu_tools: '+NAME and raw==ARGS and prior.get('name')=='mcp__pupu_tools__'+NAME))
                    requests.append(valid);send({'id':f['id'],'result':{'outcome':{'outcome':'selected','optionId':options[0]['optionId']}} if valid else {'outcome':{'outcome':'cancelled'}}})
                elif f.get('id')==i:return f
            raise TimeoutError(method)
        try:
            assert rpc(1,'initialize',{'protocolVersion':1,'clientCapabilities':{},'clientInfo':{'name':'generic-probe','version':'1'}})['result']['protocolVersion']==1
            params={'cwd':str(working),'mcpServers':[{'type':'http','name':'pupu_tools','url':f'http://127.0.0.1:{mcp.server_port}/mcp','headers':[{'name':'Authorization','value':'Bearer fixture-only'}]}]}
            if engine=='claude':params['_meta']={'claudeCode':{'options':{'tools':[],'settingSources':[],'allowDangerouslySkipPermissions':False}}}
            sid=rpc(2,'session/new',params)['result']['sessionId']
            if engine=='codex':rpc(3,'session/set_config_option',{'sessionId':sid,'configId':'mode','value':'read-only'})
            else:rpc(3,'session/set_mode',{'sessionId':sid,'modeId':'default'})
            result=rpc(4,'session/prompt',{'sessionId':sid,'prompt':[{'type':'text','text':'Run the local test callable.'}]})
            assert result.get('result',{}).get('stopReason')=='end_turn',result
            assert calls and all(requests) and requests, (calls,requests,updates)
            print(json.dumps({'engine':engine,'tool':NAME,'calls':len(calls),'native_permissions':len(requests),'stop':'end_turn'}),flush=True)
        finally:
            os.killpg(child.pid,signal.SIGTERM)
            try:child.wait(timeout=5)
            except subprocess.TimeoutExpired:os.killpg(child.pid,signal.SIGKILL);child.wait(timeout=5)
            mcp.shutdown();mcp.server_close();server.shutdown();server.server_close()
for engine in ('codex','claude'):run(engine)
