#!/usr/bin/env python3
"""Explicit local-only Codex app-server experiment, not a production Host."""
import argparse, base64, fcntl, hashlib, json, os, re, secrets, signal, subprocess, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

CODEX_SHA = 'f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6'
FIXTURE = '27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726'
def digest(path):
    with open(path, 'rb') as f: return hashlib.sha256(f.read()).hexdigest()
def line(obj): return json.dumps(obj, separators=(',', ':'))+'\n'
class State:
    def __init__(self, args):
        if digest(args.codex) != CODEX_SHA: raise ValueError('unexpected Codex executable')
        self.args=args; self.root=Path(args.state_dir)
        if not self.root.is_absolute() or self.root.is_symlink(): raise ValueError('state directory must be an absolute non-symlink path')
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        st=self.root.stat()
        if st.st_uid != os.getuid() or st.st_mode & 0o077: raise ValueError('state directory must be private and owned by caller')
        self.state_lock=open(self.root/'host.lock','a+')
        fcntl.flock(self.state_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.home=self.root/'home'; self.home.mkdir(mode=0o700,exist_ok=True); self.work=self.root/'work'; self.work.mkdir(mode=0o700,exist_ok=True)
        if self.home.is_symlink() or self.work.is_symlink(): raise ValueError('invalid state directories')
        self.token=secrets.token_urlsafe(32); self.lock=threading.RLock(); self.runs={}; self.threads={}; self.ids=0; self.waiters={}; self.resumed=set()
        self.load_state()
        self.fixture=ThreadingHTTPServer(('127.0.0.1',0), self.fixture_handler()); threading.Thread(target=self.fixture.serve_forever,daemon=True).start()
        (self.home/'config.toml').write_text('model_provider = "fixture"\nmodel = "fixture"\n[model_providers.fixture]\nname = "offline fixture"\nbase_url = "http://127.0.0.1:%d/v1"\nwire_api = "responses"\nrequires_openai_auth = false\n' % self.fixture.server_port)
        profile=self.root/'seatbelt.sb'; profile.write_text('(version 1)\n(allow default)\n(deny network*)\n(allow network-outbound (remote ip "localhost:*"))\n')
        env={'PATH':'/usr/bin:/bin','HOME':str(self.home),'CODEX_HOME':str(self.home),'TMPDIR':str(self.root)}
        self.proc=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(profile),args.codex,'app-server'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True,env=env,bufsize=1,start_new_session=True)
        threading.Thread(target=self.read,daemon=True).start()
        self.rpc('initialize',{'clientInfo':{'name':'openbox-offline-fixture','version':'0.1'},'capabilities':{'experimentalApi':True}})
        self.send({'method':'initialized','params':{}})
    def save_state(self):
        data={'version':1,'threads':self.threads,'runs':{k:{x:y for x,y in v.items() if x not in ('ready','rpc_id')} for k,v in self.runs.items()}}
        fd, name=tempfile.mkstemp(prefix='.state-',dir=self.root)
        try:
            with os.fdopen(fd,'w') as f:
                json.dump(data,f,separators=(',',':')); f.flush(); os.fsync(f.fileno())
            os.replace(name,self.root/'state.json')
            d=os.open(self.root,os.O_RDONLY)
            try: os.fsync(d)
            finally: os.close(d)
        finally:
            if os.path.exists(name): os.unlink(name)
    def load_state(self):
        path=self.root/'state.json'
        if not path.exists():
            if any(self.home.iterdir()) or any(self.work.iterdir()): raise ValueError('missing state binding')
            return
        if path.is_symlink(): raise ValueError('invalid state binding')
        data=json.loads(path.read_text())
        if set(data)!={'version','threads','runs'} or data['version']!=1 or not isinstance(data['threads'],dict) or not isinstance(data['runs'],dict): raise ValueError('invalid state binding')
        for chat,tid in data['threads'].items():
            if not isinstance(chat,str) or not chat or len(chat)>128 or not isinstance(tid,str) or not re.fullmatch(r'[0-9a-f-]{36}',tid): raise ValueError('invalid thread binding')
        self.threads=data['threads']
        for rid,run in data['runs'].items():
            if not re.fullmatch('[0-9a-f]{32}',rid) or not isinstance(run,dict) or run.get('chat_id') not in self.threads or run.get('thread_id')!=self.threads[run['chat_id']] or run.get('state') not in ('starting','running','approval','completed','failed','unknown'): raise ValueError('invalid run binding')
            if run['state'] in ('starting','running','approval'):
                run['state']='unknown'; run['error']='host restarted while operation outcome was uncertain'; run['approval']=None
            run['ready']=threading.Event(); run['ready'].set(); self.runs[rid]=run
        self.save_state()
    def validate_transcript(self,tid):
        matches=list((self.home/'sessions').rglob('*'+tid+'.jsonl')) if (self.home/'sessions').is_dir() else []
        if len(matches)!=1 or matches[0].is_symlink(): raise ValueError('missing or ambiguous saved transcript')
        try:
            with matches[0].open() as f:
                records=[json.loads(row) for row in f if row.strip()]
            if not records or any(not isinstance(row,dict) or 'type' not in row for row in records): raise ValueError('invalid transcript records')
            first=records[0]
            if first.get('type')!='session_meta' or first.get('payload',{}).get('id')!=tid: raise ValueError('invalid transcript identity')
            events=[r.get('payload',{}).get('type') for r in records if r.get('type')=='event_msg']
            completed=sum(r.get('thread_id')==tid and r.get('state')=='completed' for r in self.runs.values())
            if not completed or events.count('task_complete')<completed or not events or events[-1]!='task_complete': raise ValueError('incomplete saved transcript')
        except (OSError,ValueError,TypeError,AttributeError) as e: raise ValueError('invalid saved transcript') from e
    def fixture_handler(self):
        class Fixture(BaseHTTPRequestHandler):
            def log_message(self,*_): pass
            def do_POST(self):
                if self.path != '/v1/responses': self.send_error(404); return
                n=int(self.headers.get('Content-Length','0'))
                if n>1000000: self.send_error(413); return
                req=json.loads(self.rfile.read(n)); items=req.get('input',[])
                last_user=max((i for i,x in enumerate(items) if x.get('role')=='user'),default=-1)
                has_result=any(x.get('type')=='function_call_output' for x in items[last_user+1:]); nonce=secrets.token_hex(8)
                if has_result:
                    item={'id':'msg_'+nonce,'type':'message','role':'assistant','status':'completed','content':[{'type':'output_text','text':'Offline fixture: tool request finished. See its receipt above.'}]}
                else:
                    item={'id':'fc_'+nonce,'type':'function_call','call_id':'call_'+nonce,'name':'sha256_bytes','arguments':json.dumps({'text':'abc'}),'status':'completed'}
                response={'id':'resp_fixture','object':'response','created_at':1,'status':'completed','model':'fixture','output':[item],'usage':{'input_tokens':1,'output_tokens':1,'total_tokens':2}}
                events=[('response.created',{'type':'response.created','response':dict(response,status='in_progress',output=[])}),('response.output_item.added',{'type':'response.output_item.added','output_index':0,'item':item}),('response.output_item.done',{'type':'response.output_item.done','output_index':0,'item':item}),('response.completed',{'type':'response.completed','response':response})]
                self.send_response(200); self.send_header('Content-Type','text/event-stream'); self.end_headers()
                for event, data in events: self.wfile.write(('event: '+event+'\ndata: '+json.dumps(data)+'\n\n').encode())
        return Fixture
    def send(self,obj):
        with self.lock: self.proc.stdin.write(line(obj)); self.proc.stdin.flush()
    def rpc(self,method,params):
        import queue
        with self.lock:
            self.ids+=1; i=self.ids; q=queue.Queue(); self.waiters[i]=q; self.send({'id':i,'method':method,'params':params})
        value=q.get(timeout=30)
        if 'error' in value: raise RuntimeError(str(value['error']))
        return value['result']
    def read(self):
        for raw in self.proc.stdout:
            try: msg=json.loads(raw)
            except ValueError: continue
            with self.lock:
                if 'id' in msg and 'method' not in msg:
                    q=self.waiters.pop(msg['id'],None)
                    if q: q.put(msg)
                    continue
                params=msg.get('params',{}); tid=params.get('threadId'); run=next((r for r in self.runs.values() if r.get('thread_id')==tid and r['state'] in ('running','approval')),None)
                if not run: continue
                if msg.get('method')=='item/tool/call':
                    run['state']='approval'; run['approval']={'id':str(msg['id']),'tool':params.get('tool'),'arguments':params.get('arguments')}; run['rpc_id']=msg['id']
                elif msg.get('method')=='item/agentMessage/delta': run['text']+=params.get('delta','')
                elif msg.get('method')=='item/completed' and params.get('item',{}).get('type')=='agentMessage': run['text']=params['item']['text']
                elif msg.get('method')=='turn/completed':
                    status=params.get('turn',{}).get('status'); run['state']='completed' if status=='completed' and run['error'] is None else 'failed'; run['error']=run['error'] if run['error'] is not None else (None if status=='completed' else str(status)); self.save_state()
    def start(self,chat,text,rid):
        if not isinstance(chat,str) or not chat or len(chat)>128 or not isinstance(text,str) or not text or len(text)>4096 or not isinstance(rid,str) or not re.fullmatch('[0-9a-f]{32}',rid): raise ValueError('invalid input')
        with self.lock:
            prior=self.runs.get(rid)
            if prior:
                if prior['chat_id']!=chat or prior['input_text']!=text: raise ValueError('run identity conflict')
                ready=prior['ready']; owner=False
            else:
                if any(r['chat_id']==chat and r['state'] in ('starting','running','approval','unknown') for r in self.runs.values()): raise ValueError('chat busy')
                ready=threading.Event(); self.runs[rid]={'chat_id':chat,'input_text':text,'thread_id':self.threads.get(chat),'state':'starting','text':'','approval':None,'approval_history':[],'error':None,'ready':ready}; owner=True
                if chat in self.threads: self.save_state()
        if not owner:
            if not ready.wait(35): raise ValueError('start still pending')
            with self.lock: return {'run_id':rid,'thread_id':self.runs[rid]['thread_id']}
        dispatched=False
        try:
            if chat not in self.threads:
                spec={'type':'function','name':'sha256_bytes','description':'Compute SHA-256 through the OpenBox offline Callable','inputSchema':{'type':'object','properties':{'text':{'type':'string'}},'required':['text'],'additionalProperties':False}}
                result=self.rpc('thread/start',{'cwd':str(self.work),'model':'fixture','approvalPolicy':'never','sandbox':'read-only','dynamicTools':[spec]})
                with self.lock:
                    self.threads[chat]=result['thread']['id']; self.runs[rid]['thread_id']=self.threads[chat]; self.resumed.add(chat); self.save_state()
            elif chat not in self.resumed:
                tid=self.threads[chat]; self.validate_transcript(tid)
                result=self.rpc('thread/resume',{'threadId':tid,'cwd':str(self.work),'model':'fixture','approvalPolicy':'never','sandbox':'read-only'})
                if result.get('thread',{}).get('id')!=tid: raise ValueError('resumed thread identity mismatch')
                self.resumed.add(chat)
            tid=self.threads[chat]
            with self.lock: self.runs[rid]['thread_id']=tid; self.runs[rid]['state']='running'; self.save_state()
            dispatched=True
            self.rpc('turn/start',{'threadId':tid,'input':[{'type':'text','text':text,'text_elements':[]}]})
        except Exception as e:
            with self.lock:
                self.runs[rid]['state']='unknown' if dispatched else 'failed'; self.runs[rid]['error']=str(e)
                if self.runs[rid]['thread_id'] is not None: self.save_state()
        finally: ready.set()
        return {'run_id':rid,'thread_id':self.runs[rid]['thread_id']}
    def respond(self,rid,aid,decision):
        with self.lock:
            run=self.runs.get(rid)
            if not run or run['state']!='approval' or run['approval']['id']!=aid or decision not in ('allow','deny'): raise ValueError('stale approval')
            call=run['approval']; rpc_id=run['rpc_id']; run['approval_history'].append(dict(call,decision=decision,receipt=None)); run['approval']=None; run['state']='running'; self.save_state()
        threading.Thread(target=self.finish_tool,args=(rid,rpc_id,call,decision),daemon=True).start()
    def finish_tool(self,rid,rpc_id,call,decision):
        try:
            if call['tool']!='sha256_bytes': raise ValueError('unexpected tool')
            if decision=='allow': result=self.mcp(call['arguments']); success=True
            else: result={'status':'denied'}; success=False
            with self.lock: self.runs[rid]['receipt']=result; self.runs[rid]['approval_history'][-1]['receipt']=result
            self.send({'id':rpc_id,'result':{'success':success,'contentItems':[{'type':'inputText','text':json.dumps(result)}]}})
        except Exception as e:
            with self.lock: self.runs[rid]['error']=str(e); self.runs[rid]['receipt']={'status':'unavailable_or_unknown'}; self.runs[rid]['approval_history'][-1]['receipt']=self.runs[rid]['receipt']
            self.send({'id':rpc_id,'result':{'success':False,'contentItems':[{'type':'inputText','text':'Callable failed'}]}})
    def mcp(self,arguments):
        if set(arguments)!= {'text'} or not isinstance(arguments['text'],str) or len(arguments['text'].encode())>4096: raise ValueError('invalid callable arguments')
        env={'PATH':'/usr/bin:/bin','HOME':str(self.home),'TMPDIR':str(self.root)}
        p=subprocess.Popen([self.args.mcp,self.args.vfkit,self.args.iso],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True,env=env)
        try:
            p.stdin.write(line({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2025-03-26','capabilities':{},'clientInfo':{'name':'openbox-offline','version':'0.1'}}})); p.stdin.flush()
            response=json.loads(p.stdout.readline())
            if 'result' not in response: raise ValueError('MCP initialize failed')
            p.stdin.write(line({'jsonrpc':'2.0','method':'notifications/initialized'})); p.stdin.write(line({'jsonrpc':'2.0','id':2,'method':'tools/call','params':{'name':'sha256_bytes','arguments':{'request_id':secrets.token_hex(8),'fixture_digest':FIXTURE,'input_base64':base64.b64encode(arguments['text'].encode()).decode()}}})); p.stdin.flush()
            response=json.loads(p.stdout.readline()); result=response.get('result',{})
            if result.get('isError') or 'structuredContent' not in result: raise ValueError('MCP callable failed')
            return result['structuredContent']
        finally:
            p.terminate()
            try: p.wait(timeout=5)
            except subprocess.TimeoutExpired: p.kill(); p.wait()
    def close(self):
        self.fixture.shutdown(); os.killpg(self.proc.pid,signal.SIGTERM)
        try: self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired: os.killpg(self.proc.pid,signal.SIGKILL); self.proc.wait()
        self.state_lock.close()
def main():
    parser=argparse.ArgumentParser()
    for name in ('codex','mcp','vfkit','iso'): parser.add_argument('--'+name,required=True)
    parser.add_argument('--state-dir',required=True)
    args=parser.parse_args()
    if any(not os.path.isabs(getattr(args,n)) for n in ('codex','mcp','vfkit','iso')): parser.error('absolute paths required')
    state=State(args)
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*_): pass
        def do_POST(self):
            if self.headers.get('Authorization') != 'Bearer '+state.token: self.send_error(401); return
            try:
                n=int(self.headers.get('Content-Length','0'))
                if n<1 or n>16384: raise ValueError('invalid length')
                req=json.loads(self.rfile.read(n))
                if self.path=='/v1/offline/start' and set(req)=={'chat_id','text','run_id'}: result=state.start(req['chat_id'],req['text'],req['run_id'])
                elif self.path=='/v1/offline/poll' and set(req)=={'run_id','chat_id'}:
                    with state.lock:
                        r=state.runs.get(req['run_id'])
                        if not r or r['chat_id']!=req['chat_id']: raise ValueError('unknown run')
                        result={k:r.get(k) for k in ('state','text','approval','approval_history','error','receipt','thread_id')}
                elif self.path=='/v1/offline/respond' and set(req)=={'run_id','chat_id','approval_id','decision'}:
                    with state.lock:
                        if req['run_id'] not in state.runs or state.runs[req['run_id']]['chat_id']!=req['chat_id']: raise ValueError('unknown run')
                    state.respond(req['run_id'],req['approval_id'],req['decision']); result={'ok':True}
                else: raise ValueError('invalid request')
                body=json.dumps(result).encode(); self.send_response(200)
            except Exception as e:
                body=json.dumps({'error':str(e)}).encode(); self.send_response(400)
            self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)
    server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
    signal.signal(signal.SIGTERM, lambda *_: threading.Thread(target=server.shutdown, daemon=True).start())
    print(json.dumps({'port':server.server_port,'token':state.token}),flush=True)
    try: server.serve_forever()
    finally: server.server_close(); state.close()
if __name__=='__main__': main()
