#!/usr/bin/env python3
"""Offline ACP HTTP fixture: pinned adapters and local scripted model only."""
import argparse, fcntl, importlib, json, os, re, secrets, signal, subprocess, tempfile, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from host import State as NativeState, line

class State(NativeState):
    def __init__(self,args):
        self.args=args; self.root=Path(args.state_dir)
        if not self.root.is_absolute() or self.root.is_symlink(): raise ValueError('invalid state directory')
        self.root.mkdir(mode=0o700,parents=True,exist_ok=True)
        if self.root.stat().st_uid!=os.getuid() or self.root.stat().st_mode & 0o077: raise ValueError('state directory must be private')
        self.state_lock=open(self.root/'host.lock','a+'); fcntl.flock(self.state_lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        self.home=self.root/'binding-home'; self.home.mkdir(mode=0o700,exist_ok=True)
        self.work=self.root/'work'; self.work.mkdir(mode=0o700,exist_ok=True)
        self.token=secrets.token_urlsafe(32); self.lock=threading.RLock(); self.runs={}; self.threads={}; self.ids=0; self.waiters={}; self.resumed=set()
        marker=self.root/'engine'
        if marker.exists():
            if marker.is_symlink() or marker.read_text()!=args.engine: raise ValueError('state engine mismatch')
        else:
            if (self.root/'state.json').exists(): raise ValueError('missing state engine binding')
            marker.write_text(args.engine)
        self.load_state()
        module=importlib.import_module(args.engine+'_acp')
        tool='mcp__openbox_offline__sha256_bytes'
        self.fixture,argv,env=module.create(self.root,Path(args.assets),tool)
        threading.Thread(target=self.fixture.serve_forever,daemon=True).start()
        self.proc=subprocess.Popen(argv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True,env=env,bufsize=1,start_new_session=True)
        threading.Thread(target=self.read,daemon=True).start()
        init=self.rpc('initialize',{'protocolVersion':1,'clientCapabilities':{},'clientInfo':{'name':'openbox-offline','version':'0.1'}})
        self.can_load=init.get('agentCapabilities',{}).get('loadSession',False)
    def read(self):
        for raw in self.proc.stdout:
            try: msg=json.loads(raw)
            except ValueError: continue
            with self.lock:
                if 'id' in msg and 'method' not in msg:
                    q=self.waiters.pop(msg['id'],None)
                    if q: q.put(msg)
                    continue
                p=msg.get('params',{}); sid=p.get('sessionId')
                run=next((r for r in self.runs.values() if r.get('thread_id')==sid and r['state'] in ('running','approval')),None)
                if not run:
                    if 'id' in msg: self.send({'jsonrpc':'2.0','id':msg['id'],'error':{'code':-32600,'message':'unowned request'}})
                    continue
                method=msg.get('method')
                if method=='session/request_permission':
                    opts=p.get('options',[]); allow=[o for o in opts if o.get('kind')=='allow_once']; deny=[o for o in opts if o.get('kind')=='reject_once']
                    tool=p.get('toolCall',{}); toolid=tool.get('toolCallId')
                    if self.args.engine=='codex':
                        proposal=run.get('proposals',{}).get(toolid)
                        if not proposal:
                            self.send({'jsonrpc':'2.0','id':msg['id'],'result':{'outcome':{'outcome':'cancelled'}}}); continue
                        tool=dict(tool,title=proposal['title'],rawInput=proposal['arguments'])
                    if len(allow)!=1 or len(deny)!=1 or not isinstance(toolid,str) or not toolid:
                        self.send({'jsonrpc':'2.0','id':msg['id'],'result':{'outcome':{'outcome':'cancelled'}}}); continue
                    aid=secrets.token_hex(16); run['state']='approval';run['approval']={'id':aid,'tool':tool.get('title','tool'),'arguments':tool.get('rawInput',{}),'tool_call_id':toolid};run['rpc_id']=msg['id'];run['options']={'allow':allow[0]['optionId'],'deny':deny[0]['optionId']}; self.save_state()
                elif method=='session/update':
                    u=p.get('update',{})
                    if self.args.engine=='codex' and u.get('sessionUpdate')=='tool_call':
                        raw=u.get('rawInput',{}); callid=u.get('toolCallId'); arguments=raw.get('arguments') if isinstance(raw,dict) else None
                        if (isinstance(callid,str) and callid and isinstance(raw,dict) and raw.get('server')=='openbox_offline' and raw.get('tool')=='sha256_bytes' and isinstance(arguments,dict) and set(arguments)=={'request_id','fixture_digest','input_base64'} and all(isinstance(v,str) for v in arguments.values()) and re.fullmatch(r'fixture-[0-9a-f]{32}',arguments['request_id']) and arguments['fixture_digest']=='27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726' and arguments['input_base64']=='YWJj'):
                            run.setdefault('proposals',{})[callid]={'title':u.get('title','tool'),'arguments':arguments}
                    if u.get('sessionUpdate')=='agent_message_chunk' and u.get('content',{}).get('type')=='text': run['text']+=u['content'].get('text','')
                    if u.get('sessionUpdate')=='tool_call_update' and u.get('rawOutput') is not None:
                        matching=[a for a in run['approval_history'] if a.get('tool_call_id')==u.get('toolCallId') and a.get('decision')=='allow']
                        if len(matching)==1:
                            try:
                                receipt=json.loads(u['rawOutput']) if isinstance(u['rawOutput'],str) else u['rawOutput']
                                if self.args.engine=='codex': receipt=receipt.get('result',{}).get('structuredContent')
                                if not isinstance(receipt,dict) or receipt.get('request_id')!=matching[0].get('arguments',{}).get('request_id'): raise ValueError('receipt identity mismatch')
                                matching[0]['receipt']=receipt;run['receipt']=receipt;self.save_state()
                            except (ValueError,TypeError): run['error']='invalid tool receipt'
    def send(self,obj):
        with self.lock:
            obj.setdefault('jsonrpc','2.0'); self.proc.stdin.write(line(obj)); self.proc.stdin.flush()
    def start(self,chat,text,rid):
        if not isinstance(chat,str) or not chat or len(chat)>128 or not isinstance(text,str) or not text or len(text)>4096 or not isinstance(rid,str) or not re.fullmatch('[0-9a-f]{32}',rid): raise ValueError('invalid input')
        with self.lock:
            prior=self.runs.get(rid)
            if prior:
                if prior['chat_id']!=chat or prior['input_text']!=text: raise ValueError('run identity conflict')
                ready=prior['ready']; owner=False
            else:
                if any(r['chat_id']==chat and r['state'] in ('starting','running','approval','unknown') for r in self.runs.values()): raise ValueError('chat busy')
                ready=threading.Event();self.runs[rid]={'chat_id':chat,'input_text':text,'thread_id':self.threads.get(chat),'state':'starting','text':'','approval':None,'approval_history':[],'error':None,'ready':ready};owner=True
                if chat in self.threads: self.save_state()
        if not owner:
            if not ready.wait(35): raise ValueError('start still pending')
            return {'run_id':rid,'thread_id':self.runs[rid]['thread_id']}
        try:
            command=self.args.mcp; arguments=[self.args.vfkit,self.args.iso]
            mcp=[{'name':'openbox_offline','command':command,'args':arguments,'env':[]}]
            params={'cwd':str(self.work),'mcpServers':mcp}
            if chat not in self.threads:
                result=self.rpc('session/new',params); sid=result['sessionId']
                if not isinstance(sid,str) or not re.fullmatch('[0-9a-f-]{36}',sid): raise ValueError('invalid session id')
                with self.lock:
                    self.threads[chat]=sid;self.runs[rid]['thread_id']=sid;self.resumed.add(chat);self.save_state()
            elif chat not in self.resumed:
                if not self.can_load: raise ValueError('session load unsupported')
                self.rpc('session/load',dict(params,sessionId=self.threads[chat]));self.resumed.add(chat)
            sid=self.threads[chat]
            if self.args.engine=='claude': self.rpc('session/set_mode',{'sessionId':sid,'modeId':'default'})
            else:
                mode=self.rpc('session/set_config_option',{'sessionId':sid,'configId':'mode','value':'read-only'})
                selected=[v.get('currentValue') for v in mode.get('configOptions',[]) if v.get('id')=='mode']
                if selected!=['read-only']: raise ValueError('read-only mode not accepted')
            with self.lock: self.runs[rid]['state']='running';self.save_state()
            threading.Thread(target=self.prompt,args=(rid,sid,text),daemon=True).start()
        except Exception as e:
            with self.lock:
                self.runs[rid]['state']='failed';self.runs[rid]['error']=str(e)
                if self.runs[rid]['thread_id']: self.save_state()
        finally: ready.set()
        return {'run_id':rid,'thread_id':self.runs[rid]['thread_id']}
    def prompt(self,rid,sid,text):
        try:
            result=self.rpc('session/prompt',{'sessionId':sid,'prompt':[{'type':'text','text':text}]})
            with self.lock:
                run=self.runs[rid];run['state']='completed' if result.get('stopReason')=='end_turn' and not run['error'] else 'failed';run['error']=run['error'] or (None if run['state']=='completed' else str(result.get('stopReason')));self.save_state()
        except Exception as e:
            with self.lock: self.runs[rid]['state']='unknown';self.runs[rid]['error']=str(e);self.save_state()
    def respond(self,rid,aid,decision):
        with self.lock:
            run=self.runs.get(rid)
            if not run or run['state']!='approval' or run['approval']['id']!=aid or decision not in ('allow','deny'): raise ValueError('stale approval')
            option=run['options'][decision]; rpc_id=run['rpc_id'];run['approval_history'].append(dict(run['approval'],decision=decision,receipt=None));run['approval']=None;run['state']='running';self.save_state()
            self.send({'id':rpc_id,'result':{'outcome':{'outcome':'selected','optionId':option}}})
    def close(self):
        self.fixture.shutdown();self.fixture.server_close();os.killpg(self.proc.pid,signal.SIGTERM)
        try:self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:os.killpg(self.proc.pid,signal.SIGKILL);self.proc.wait()
        self.state_lock.close()

def main():
    parser=argparse.ArgumentParser()
    for name in ('state-dir','engine','assets','mcp','vfkit','iso'): parser.add_argument('--'+name,required=True)
    args=parser.parse_args()
    if args.engine not in ('codex','claude') or any(not os.path.isabs(getattr(args,n.replace('-','_'))) for n in ('state-dir','assets','mcp','vfkit','iso')): parser.error('invalid engine or paths')
    state=State(args)
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*_): pass
        def do_POST(self):
            if self.headers.get('Authorization')!='Bearer '+state.token:self.send_error(401);return
            try:
                n=int(self.headers.get('Content-Length','0'))
                if n<1 or n>16384:raise ValueError('invalid length')
                req=json.loads(self.rfile.read(n))
                if self.path=='/v1/offline/start' and set(req)=={'chat_id','text','run_id'}:result=state.start(req['chat_id'],req['text'],req['run_id'])
                elif self.path=='/v1/offline/poll' and set(req)=={'run_id','chat_id'}:
                    with state.lock:
                        r=state.runs.get(req['run_id'])
                        if not r or r['chat_id']!=req['chat_id']:raise ValueError('unknown run')
                        result={k:r.get(k) for k in ('state','text','approval','approval_history','error','receipt','thread_id')}
                elif self.path=='/v1/offline/respond' and set(req)=={'run_id','chat_id','approval_id','decision'}:
                    with state.lock:
                        if req['run_id'] not in state.runs or state.runs[req['run_id']]['chat_id']!=req['chat_id']:raise ValueError('unknown run')
                    state.respond(req['run_id'],req['approval_id'],req['decision']);result={'ok':True}
                else:raise ValueError('invalid request')
                body=json.dumps(result).encode();self.send_response(200)
            except Exception as e:body=json.dumps({'error':str(e)}).encode();self.send_response(400)
            self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
    server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
    signal.signal(signal.SIGTERM,lambda *_:threading.Thread(target=server.shutdown,daemon=True).start())
    print(json.dumps({'port':server.server_port,'token':state.token}),flush=True)
    try:server.serve_forever()
    finally:server.server_close();state.close()
if __name__=='__main__':main()
