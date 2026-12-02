"""Offline persistence fencing regressions; no model, network, or user state."""
import json
import tempfile
import threading
import unittest
from pathlib import Path
from host import State

class RecoveryTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(); self.root=Path(self.tmp.name)
        self.home=self.root/'home'; self.home.mkdir(); self.work=self.root/'work'; self.work.mkdir()
        self.tid='12345678-1234-1234-1234-123456789abc'; self.rid='a'*32
    def tearDown(self): self.tmp.cleanup()
    def state(self):
        s=State.__new__(State);s.root=self.root;s.home=self.home;s.work=self.work;s.lock=threading.RLock();s.runs={};s.threads={}
        return s
    def write(self,state):
        (self.root/'state.json').write_text(json.dumps({'version':1,'threads':{'chat':self.tid},'runs':{self.rid:{'chat_id':'chat','thread_id':self.tid,'input_text':'x','state':state,'approval':{'id':'old'},'approval_history':[],'text':'','error':None}}}))
    def test_inflight_is_unknown_and_approval_fenced(self):
        self.write('approval');s=self.state();s.load_state()
        self.assertEqual(s.runs[self.rid]['state'],'unknown');self.assertIsNone(s.runs[self.rid]['approval'])
        with self.assertRaises(ValueError):s.respond(self.rid,'old','allow')
        with self.assertRaises(ValueError):s.start('chat','again','b'*32)
    def test_missing_or_corrupt_transcript_refused(self):
        s=self.state()
        with self.assertRaises(ValueError):s.validate_transcript(self.tid)
        d=self.home/'sessions';d.mkdir();p=d/('rollout-'+self.tid+'.jsonl');p.write_text(json.dumps({'type':'session_meta','payload':{'id':self.tid}})+'\n{broken')
        with self.assertRaises(ValueError):s.validate_transcript(self.tid)
    def test_invalid_binding_fails_closed(self):
        self.write('completed');data=json.loads((self.root/'state.json').read_text());data['runs'][self.rid]['thread_id']='other';(self.root/'state.json').write_text(json.dumps(data))
        with self.assertRaises(ValueError):self.state().load_state()
if __name__=='__main__':unittest.main()
