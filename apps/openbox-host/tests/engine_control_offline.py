"""Opt-in real Host HTTP acceptance; requires fixed verified local VM assets."""
import argparse
import http.client
import json
import os
from pathlib import Path
import signal
import subprocess
import time
from urllib.parse import urlsplit


def main():
    p=argparse.ArgumentParser(description=__doc__)
    for name in ('host','vfkit','iso','assets'): p.add_argument('--'+name, type=Path, required=True)
    a=p.parse_args()
    host=subprocess.Popen([str(a.host.resolve()), '--offline-engine-sessions', str(a.vfkit), str(a.iso), str(a.assets)], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    try:
        bootstrap=json.loads(host.stdout.readline()); url=urlsplit(bootstrap['endpoint']); token=bootstrap['token']
        def request(path, command, auth=True):
            conn=http.client.HTTPConnection(url.hostname,url.port,timeout=10)
            payload=json.dumps({'version':{'major':1,'minor':0},'request_id':'test-1','command':command})
            headers={'Content-Type':'application/json','Host':url.netloc}
            if auth: headers['Authorization']='Bearer '+token
            conn.request('POST',path,payload,headers); response=conn.getresponse(); data=json.loads(response.read()); conn.close(); return response.status,data
        status,hello=request('/v1/control',{'type':'negotiate'}); assert status==200; epoch=hello['result']['epoch']
        def op(kind,key,engine=None,ep=epoch,auth=True):
            c={'type':kind,'epoch':ep,'request_key':key}
            if engine is not None: c['engine']=engine
            return request('/v1/engine-control',c,auth)
        assert op('start_engine_session','deny','claude',auth=False)[0]==401
        assert op('query_engine_session','unknown')[0]==404
        assert op('query_engine_session','unknown',ep='other')[0]==409
        def await_state(key, target):
            end=time.monotonic()+120
            while time.monotonic()<end:
                status,body=op('query_engine_session',key); assert status==200
                if body['result']['state']==target: return body['result']
                if body['result']['state']=='unknown' and target!='unknown': raise AssertionError(body['result'])
                time.sleep(.1)
            raise AssertionError('engine control deadline')
        assert op('start_engine_session','claude','claude')[0]==200
        live=await_state('claude','session_open')
        assert live['resident_session'] is True and live['prompt_available'] is False and live['status_revision'] >= 1
        assert op('start_engine_session','claude','claude')[1]['result']['attempt_id']==live['attempt_id']
        assert op('start_engine_session','busy','codex')[0]==429
        # Each HTTP call disconnects. Observe a second guest-backed status afterwards.
        deadline=time.monotonic()+12
        while time.monotonic()<deadline:
            current=op('query_engine_session','claude')[1]['result']
            if current['status_revision']>live['status_revision']: break
            time.sleep(.1)
        else: raise AssertionError('no second retained status')
        assert current['state']=='session_open' and current['resident_session'] is True
        assert op('stop_engine_session','claude')[1]['result']['state'] in ('close_requested','closed')
        closed=await_state('claude','closed')
        assert closed['resident_session'] is False
        assert op('start_engine_session','claude','claude')[1]['result']==closed
        print('claude session_open -> status -> closed',flush=True)
        assert op('start_engine_session','codex','codex')[0]==200
        result=await_state('codex','auth_required')
        assert result['resident_session'] is False and result['prompt_available'] is False
        assert op('start_engine_session','codex','codex')[1]['result']==result
        print('codex auth_required after cleanup',flush=True)
        status,first=op('start_engine_session','stop','claude'); assert status==200
        assert first['result']['resident_session'] is False and first['result']['prompt_available'] is False
        assert op('start_engine_session','stop','claude')[1]['result']['attempt_id']==first['result']['attempt_id']
        assert op('start_engine_session','stop','codex')[0]==409
        assert op('start_engine_session','busy','codex')[0]==429
        assert op('stop_engine_session','stop')[1]['result']['state'] in ('close_requested','unknown')
        assert await_state('stop','unknown')['state']=='unknown'
        assert op('start_engine_session','quarantined','codex')[0]==429
        print('PASS auth, key conflict, capacity, stop, replay, both real offline guests')
    finally:
        if host.poll() is None:
            host.send_signal(signal.SIGTERM)
            try: host.wait(timeout=90)
            except subprocess.TimeoutExpired: host.kill(); host.wait()
    # Catchable Host termination while a real retained VM is running.
    host=subprocess.Popen([str(a.host.resolve()), '--offline-engine-sessions', str(a.vfkit), str(a.iso), str(a.assets)], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    owned_vm_group=None
    try:
        bootstrap=json.loads(host.stdout.readline()); url=urlsplit(bootstrap['endpoint']); token=bootstrap['token']
        status,hello=request('/v1/control',{'type':'negotiate'}); assert status==200; epoch=hello['result']['epoch']
        assert op('start_engine_session','terminate-live','claude',ep=epoch)[0]==200
        end=time.monotonic()+120
        while time.monotonic()<end:
            state=op('query_engine_session','terminate-live',ep=epoch)[1]['result']
            if state['state']=='session_open': break
            if state['state']=='unknown': raise AssertionError('retained start failed')
            time.sleep(.1)
        else: raise AssertionError('retained start deadline')
        rows=subprocess.check_output(['/bin/ps','-axo','pid=,ppid=,pgid=,command='],text=True).splitlines()
        rows=[line.strip().split(None,3) for line in rows]
        rows=[(int(r[0]),int(r[1]),int(r[2]),r[3]) for r in rows if len(r)==4 and all(x.isdigit() for x in r[:3])]
        workers=[r for r in rows if r[1]==host.pid and 'retained_worker.py' in r[3]]
        vms=[r for r in rows if any(r[1]==w[0] for w in workers) and r[0]==r[2] and os.path.realpath(r[3].split()[0])==str(a.vfkit.resolve())]
        assert len(vms)==1 and os.getsid(vms[0][0])==vms[0][0]
        owned_vm_group=vms[0][2]
        host.send_signal(signal.SIGTERM); host.wait(timeout=90)
        assert host.returncode==0
        try: os.killpg(owned_vm_group,0)
        except ProcessLookupError: pass
        else: raise AssertionError('retained VM group survived Host termination')
        print('PASS live retained Host TERM -> VM group gone',flush=True)
    finally:
        if host.poll() is None:
            host.send_signal(signal.SIGTERM)
            try: host.wait(timeout=90)
            except subprocess.TimeoutExpired: host.kill(); host.wait()
        if owned_vm_group is not None:
            try: os.killpg(owned_vm_group,signal.SIGKILL)
            except ProcessLookupError: pass
    # A separate epoch with missing assets must settle Unknown and quarantine capacity.
    host=subprocess.Popen([str(a.host.resolve()), '--offline-engine-sessions', str(a.vfkit), str(a.iso), '/nonexistent-openbox-assets'], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    try:
        bootstrap=json.loads(host.stdout.readline()); url=urlsplit(bootstrap['endpoint']); token=bootstrap['token']
        status,hello=request('/v1/control',{'type':'negotiate'}); assert status==200; epoch=hello['result']['epoch']
        assert op('start_engine_session','missing','claude',ep=epoch)[0]==200
        end=time.monotonic()+10
        while time.monotonic()<end:
            status,body=op('query_engine_session','missing',ep=epoch); assert status==200
            if body['result']['state']=='unknown': break
            time.sleep(.05)
        else: raise AssertionError('missing assets did not settle Unknown')
        assert op('start_engine_session','later','codex',ep=epoch)[0]==429
        print('PASS missing assets -> Unknown -> quarantined',flush=True)
    finally:
        if host.poll() is None:
            host.send_signal(signal.SIGTERM)
            try: host.wait(timeout=90)
            except subprocess.TimeoutExpired: host.kill(); host.wait()


if __name__=='__main__': main()
