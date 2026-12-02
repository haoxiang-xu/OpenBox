"""Native pinned CLI question E2E with deterministic loopback model only."""
import base64,hashlib,json,os,queue,signal,subprocess,sys,tempfile,threading,time
from pathlib import Path
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from urllib.request import Request,build_opener,ProxyHandler
from urllib.error import HTTPError
ROOT=Path(__file__).resolve().parents[3]
ASSETS=Path(os.environ.get('OPENBOX_TEST_ASSETS','/private/tmp/openbox-helper-qa-assets'))
NODE=Path(os.environ.get('OPENBOX_TEST_NODE','/Users/red/.nvm/versions/node/v24.18.0/bin/node'))
HOST=Path(sys.argv[1]).resolve();HTTP=build_opener(ProxyHandler({}))

def case(engine,action,crash=False,unsupported=False):
    with_tools=unsupported
    observed=[]
    class Model(BaseHTTPRequestHandler):
        def log_message(self,*_):pass
        def do_POST(self):
            body=json.loads(self.rfile.read(int(self.headers['content-length']))); observed.append(body)
            if engine=='codex':
                user=max((i for i,x in enumerate(body.get('input',[])) if x.get('role')=='user'),default=-1)
                items=body.get('input',[]);outputs=[x for x in items[user+1:] if x.get('type') in ('function_call_output','custom_tool_call_output')]
                if len(outputs)>=2:item={'id':'msg_fixture','type':'message','role':'assistant','status':'completed','content':[{'type':'output_text','text':'Question answered'}]}
                else:
                    q={'questions':[{'id':'q1','header':'First','question':'Choose one','isOther':True,'isSecret':False,'options':[{'label':'Alpha','description':'first'},{'label':'Beta','description':'second'}]},{'id':'q2','header':'Second','question':'Explain','isOther':False,'isSecret':False,'options':[{'label':'Yes','description':'yes'},{'label':'No','description':'no'}]}]}
                    item={'id':'fc_fixture_'+str(user)+'_'+str(len(outputs)),'type':'function_call','call_id':'call_fixture_'+str(user)+'_'+str(len(outputs)),'name':'request_user_input','arguments':json.dumps(q),'status':'completed'}
                response={'id':'resp_fixture','object':'response','created_at':1,'status':'completed','model':'fixture','output':[item],'usage':{'input_tokens':1,'output_tokens':1,'total_tokens':2}}
                frames=[('response.created',{'type':'response.created','response':dict(response,status='in_progress',output=[])}),('response.output_item.added',{'type':'response.output_item.added','output_index':0,'item':item}),('response.output_item.done',{'type':'response.output_item.done','output_index':0,'item':item}),('response.completed',{'type':'response.completed','response':response})]
            else:
                messages=body['messages']
                def tool_results(message):
                    content=message.get('content',[])
                    return [x for x in content if isinstance(x,dict) and x.get('type')=='tool_result'] if isinstance(content,list) else []
                user=max((i for i in (1,2) if 'Ask the fixture questions turn '+str(i) in json.dumps(messages)),default=-1)
                outputs=[x for message in messages for x in tool_results(message) if str(x.get('tool_use_id','')).startswith('toolu_fixture_'+str(user)+'_')]
                if len(outputs)>=2 or user<0:block={'type':'text','text':''};delta={'type':'text_delta','text':'Question answered'};stop='end_turn'
                else:
                    block={'type':'tool_use','id':'toolu_fixture_'+str(user)+'_'+str(len(outputs)),'name':'AskUserQuestion','input':{}}
                    q={'questions':[{'question':'Choose one','header':'Choice','options':[{'label':'Alpha','description':'first'},{'label':'Beta','description':'second'}],'multiSelect':False},{'question':'Choose many','header':'Multi','options':[{'label':'Red','description':'red'},{'label':'Blue','description':'blue'}],'multiSelect':True}]}
                    delta={'type':'input_json_delta','partial_json':json.dumps(q)};stop='tool_use'
                msg={'id':'msg_fixture','type':'message','role':'assistant','content':[],'model':body['model'],'stop_reason':None,'stop_sequence':None,'usage':{'input_tokens':1,'output_tokens':0}}
                frames=[('message_start',{'type':'message_start','message':msg}),('content_block_start',{'type':'content_block_start','index':0,'content_block':block}),('content_block_delta',{'type':'content_block_delta','index':0,'delta':delta}),('content_block_stop',{'type':'content_block_stop','index':0}),('message_delta',{'type':'message_delta','delta':{'stop_reason':stop,'stop_sequence':None},'usage':{'output_tokens':1}}),('message_stop',{'type':'message_stop'})]
            output=''.join('event: '+name+'\ndata: '+json.dumps(data)+'\n\n' for name,data in frames).encode();self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Content-Length',str(len(output)));self.end_headers();self.wfile.write(output)
    with tempfile.TemporaryDirectory(prefix='pupu-native-question-') as tmp:
        root=Path(tmp);state=root/'state';state.mkdir(mode=0o700)
        if unsupported:
            home=state/'home'; home.mkdir(mode=0o700); catalog=json.loads((ROOT/'apps/openbox-host/tests/fixture-text-only-model.json').read_text()); (home/'fixture-model-catalog.json').write_text(json.dumps(catalog))
        model=ThreadingHTTPServer(('127.0.0.1',0),Model);threading.Thread(target=model.serve_forever,daemon=True).start()
        host=subprocess.Popen([str(HOST),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
        try:
            line=host.stdout.readline()
            if not line:raise RuntimeError(host.stderr.read()[:500])
            boot=json.loads(line)
            def post(path,data):
                req=Request(boot['endpoint']+path,data=json.dumps(data).encode(),headers={'Authorization':'Bearer '+boot['token'],'Content-Type':'application/json'},method='POST')
                try:
                    with HTTP.open(req,timeout=10) as response:return json.load(response)
                except HTTPError as e:
                    print('HTTPFAIL',e.read().decode()[:1000],flush=True); raise
            def rejected(data):
                try:post('/v1/offline/question_respond',data)
                except HTTPError as error:assert error.code in (400,422),error.code
                else:raise AssertionError('invalid question response was accepted')
            assert post('/v1/offline/question_capabilities',{})=={'schema':'openbox.offline.question-capabilities.v1','supported':True}
            caps=post('/v1/offline/media_capabilities',{}); assert caps=={'schema':'openbox.offline.media-capabilities.v1','image':True,'native_pdf':engine=='claude','model_image_guard':'adapter' if engine=='codex' else 'unknown','max_part_bytes':4194304,'max_total_bytes':8388608,'max_parts':16},caps
            first_sid=None;previous_reply=None
            raw=b'attachment text'; digest=hashlib.sha256(raw).hexdigest(); parts=[{'type':'text','name':'a.txt','mime_type':'text/plain','data_base64':base64.b64encode(raw).decode(),'sha256':digest,'attachment_id':'a','source_sha256':digest,'page_number':None}]
            image=base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGM0SpnGwMDAxMDAwMDAAAAN1gEwpPE8dQAAAABJRU5ErkJggg=='); image_digest=hashlib.sha256(image).hexdigest(); parts.append({'type':'image','name':'tiny.png','mime_type':'image/png','data_base64':base64.b64encode(image).decode(),'sha256':image_digest,'attachment_id':'b','source_sha256':image_digest,'page_number':None})
            parts.extend([{'type':'image','name':f'derived-{page}.png','mime_type':'image/png','data_base64':base64.b64encode(image).decode(),'sha256':image_digest,'attachment_id':'original-pdf','source_sha256':'a'*64,'page_number':page} for page in (1,2)])
            if engine=='claude':
                pdf=b'%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n'; pdf_digest=hashlib.sha256(pdf).hexdigest(); parts.append({'type':'pdf','name':'fixture.pdf','mime_type':'application/pdf','data_base64':base64.b64encode(pdf).decode(),'sha256':pdf_digest,'attachment_id':'pdf','source_sha256':pdf_digest,'page_number':None})
            for turn in range(2):
                run={'chat_id':'question-chat','run_id':('a' if turn==0 else 'b')*32}; binding={'schema':'openbox.tools.binding.v1','binding_id':run['run_id'],'revision':'a'*64,'tools':[{'name':'read_fixture','description':'test','inputSchema':{'type':'object'},'toolkit_id':'fixture'}]} if with_tools else None; start=post('/v1/offline/start',{**run,'text':'Ask the fixture questions turn '+str(turn+1),'prompt_parts':parts,**({'tool_binding':binding} if binding else {})})
                if unsupported:
                    deadline=time.monotonic()+30
                    while time.monotonic()<deadline:
                        result=post('/v1/offline/poll',run)
                        if result['state'] in ('failed','unknown','completed'): break
                        time.sleep(.05)
                    assert result['state']=='failed' and result['error']=='OPENBOX_IMAGE_UNSUPPORTED' and result['no_request_sent'] is True and not observed,(result,len(observed))
                    print(json.dumps({'engine':engine,'unsupported':'predispatch','provider_requests':len(observed)}),flush=True)
                    unsupported=False;parts=parts[:1];run['run_id']='c'*32; binding['binding_id']=run['run_id']
                    start=post('/v1/offline/start',{**run,'text':'Ask the fixture questions turn '+str(turn+1),'prompt_parts':parts,**({'tool_binding':binding} if binding else {})})
                if first_sid is None:first_sid=start['thread_id']
                else:assert start['thread_id']==first_sid,(first_sid,start)
                deadline=time.monotonic()+60;replies=[]
                while time.monotonic()<deadline:
                    result=post('/v1/offline/poll',run)
                    q=result.get('question')
                    if q and crash:
                        # Only enumerate this test Host's own direct child groups, then
                        # explicitly clean those groups after the intentional crash.
                        ps=subprocess.check_output(['/bin/ps','-axo','pid=,ppid='],text=True)
                        pairs=[tuple(map(int,line.split())) for line in ps.splitlines() if len(line.split())==2]
                        children={pid for pid,parent in pairs if parent==host.pid}
                        owned_groups=[]
                        for pid in children:
                            try:
                                if os.getpgid(pid)==pid:owned_groups.append(pid)
                            except ProcessLookupError:pass
                        os.killpg(host.pid,signal.SIGKILL);host.wait(timeout=10)
                        for group in owned_groups:
                            try:os.killpg(group,signal.SIGKILL)
                            except ProcessLookupError:pass
                        host=subprocess.Popen([str(HOST),'--offline-pupu-chat-acp',engine,str(state),str(ASSETS),str(NODE) if engine=='codex' else '-',str(model.server_port)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
                        line=host.stdout.readline()
                        if not line:raise RuntimeError(host.stderr.read()[:500])
                        boot=json.loads(line)
                        recovered=post('/v1/offline/poll',run)
                        assert recovered['state']=='unknown' and recovered.get('question') is None,recovered
                        rejected({**run,'question_id':q['id'],'revision':q['revision'],'action':'cancel','answers':{}})
                        print(json.dumps({'engine':engine,'host_restart':'unknown','old_question':'fenced'}),flush=True);return
                    if q and all(x['question_id']!=q['id'] for x in replies):
                        answers={}
                        for f in q['fields']:
                            if f['kind']=='single':answers[f['key']]=f['options'][0]['value']
                            elif f['kind']=='multi':answers[f['key']]=[o['value'] for o in f['options']]
                            elif f['custom_for']:answers[f['key']]='custom text'
                            elif f['required']:answers[f['key']]='free text'
                        if action!='accept':answers={}
                        reply={**run,'question_id':q['id'],'revision':q['revision'],'action':action,'answers':answers}
                        rejected({**reply,'revision':'0'*32})
                        rejected({**reply,'run_id':'f'*32})
                        if action=='accept':rejected({**reply,'answers':{**answers,'unknown':'no'}})
                        else:rejected({**reply,'answers':{'unexpected':'no'}})
                        assert post('/v1/offline/question_respond',reply)=={'ok':True,'replayed':False};replies.append(reply)
                        assert post('/v1/offline/question_respond',reply)=={'ok':True,'replayed':True}
                        rejected({**reply,'action':'cancel' if action!='cancel' else 'decline','answers':{}})
                    if result['state'] in ('failed','unknown','completed'):break
                    time.sleep(.05)
                else:raise TimeoutError(result)
                assert result['state']=='completed' and len(replies)==2,(result,replies,[(m.get('role'),m.get('content')) for request in observed[-3:] for m in request.get('messages',[])][-8:])
                assert post('/v1/offline/start',{**run,'text':'Ask the fixture questions turn '+str(turn+1),'prompt_parts':parts,**({'tool_binding':binding} if binding else {})})['thread_id']==start['thread_id']
                changed=[dict(part) for part in parts]; changed[0]['attachment_id']='changed'
                try: post('/v1/offline/start',{**run,'text':'Ask the fixture questions turn '+str(turn+1),'prompt_parts':changed,**({'tool_binding':binding} if binding else {})})
                except HTTPError as error: assert error.code==400
                else: raise AssertionError('attachment identity conflict accepted')
                saved=(state/'state.json').read_text(); assert base64.b64encode(image).decode() not in saved and base64.b64encode(raw).decode() not in saved and digest in saved

                assert len(result['question_history'])==2,result
                if previous_reply:
                    assert post('/v1/offline/question_respond',previous_reply)=={'ok':True,'replayed':True}
                previous_reply=replies[0]
                print(json.dumps({'engine':engine,'action':action,'turn':turn+1,'session_id':first_sid,'questions':len(replies),'history':len(result['question_history'])}),flush=True)
            assert any('attachment text' in json.dumps(request) for request in observed), 'attachment missing from native provider wire'
            if engine=='claude': assert any('document' in json.dumps(request) and base64.b64encode(pdf).decode() in json.dumps(request) for request in observed), 'native PDF missing from provider wire'
            if len(parts)>1:
                assert any(('input_image' if engine=='codex' else base64.b64encode(image).decode()) in json.dumps(request) for request in observed), 'image missing from native provider wire'
                persisted=json.loads((state/'state.json').read_text()); assert '"page_number": 1' in json.dumps(persisted) and '"page_number": 2' in json.dumps(persisted)
            if action=='accept' and engine=='codex':
                outputs=[item.get('output') for request in observed for item in request.get('input',[]) if item.get('type')=='function_call_output' and str(item.get('call_id','')).startswith('call_fixture_')]
                assert any('Alpha' in json.dumps(output) and 'Yes' in json.dumps(output) and 'custom text' in json.dumps(output) for output in outputs),outputs
            elif action=='accept':
                results=[item for request in observed for message in request.get('messages',[]) for item in (message.get('content') if isinstance(message.get('content'),list) else []) if isinstance(item,dict) and item.get('type')=='tool_result' and str(item.get('tool_use_id','')).startswith('toolu_fixture_')]
                assert any('Alpha' in json.dumps(item) and 'Red' in json.dumps(item) and 'Blue' in json.dumps(item) and 'custom text' in json.dumps(item) for item in results),results
            elif engine=='codex':
                outputs=[item.get('output') for request in observed for item in request.get('input',[]) if item.get('type')=='function_call_output' and str(item.get('call_id','')).startswith('call_fixture_')]
                decoded=[json.loads(output) for output in outputs if isinstance(output,str) and output.startswith('{')]
                assert decoded and all(value=={'answers':{}} for value in decoded),outputs
            else:
                results=[item for request in observed for message in request.get('messages',[]) for item in (message.get('content') if isinstance(message.get('content'),list) else []) if isinstance(item,dict) and item.get('type')=='tool_result' and str(item.get('tool_use_id','')).startswith('toolu_fixture_')]
                assert results and all(bool(item.get('is_error'))==(action=='cancel') for item in results),results
        finally:
            os.killpg(host.pid,signal.SIGTERM)
            try:host.wait(timeout=10)
            except subprocess.TimeoutExpired:os.killpg(host.pid,signal.SIGKILL);host.wait(timeout=5)
            model.shutdown();model.server_close()
case('codex','accept',unsupported=True)
