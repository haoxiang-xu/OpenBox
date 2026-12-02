import gzip
import hashlib
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import lab


class LabTests(unittest.TestCase):
    def test_newc_exact_members_and_rejects_duplicate_or_wrong_bytes(self):
        expected = {'x': (1, hashlib.sha256(b'a').hexdigest())}
        with patch.object(lab, 'GUEST_FILES', expected):
            self.assertEqual(lab.selected_newc(gzip.decompress(lab.newc([('x', stat.S_IFREG | 0o755, b'a')]))), {'x': b'a'})
            for entries in ([('x', stat.S_IFREG, b'a'), ('x', stat.S_IFREG, b'a')],
                            [('x', stat.S_IFLNK, b'a')], [('x', stat.S_IFREG, b'b')], []):
                with self.subTest(entries=entries), self.assertRaises(ValueError):
                    lab.selected_newc(gzip.decompress(lab.newc(entries)))

    def test_file_identity_and_symlink_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'asset'; source.write_bytes(b'a')
            link = root / 'link'; link.symlink_to(source)
            expected = (1, hashlib.sha256(b'a').hexdigest())
            lab.check_file(source, expected)
            with self.assertRaises(ValueError): lab.check_file(link, expected)
            with self.assertRaises(ValueError): lab.check_file(source, (1, '0' * 64))
            with self.assertRaises(ValueError): lab.check_file(Path('relative'), expected)

    def test_witness_rejects_missing_repeated_canary_interface_and_routes(self):
        nonce = '123'
        good = (b'OPENBOX_123_START\nINTERFACES=lo\nCANARY=absent\nCPUS=2\n'
                b'MemTotal: 220532 kB\nIPV4_START\nIPV4_END\nIPV6_START\n:: lo\nIPV6_END\nOPENBOX_123_DONE\n')
        self.assertEqual(lab.parse_witness(good, nonce)['cpus_observed'], 2)
        for bad in (good.replace(b'CANARY=absent', b'CANARY=present'),
                    good.replace(b'INTERFACES=lo', b'INTERFACES=eth0'),
                    good.replace(b'INTERFACES=lo\n', b'INTERFACES=lo\neth0\n'),
                    good.replace(b'IPV4_START\n', b'IPV4_START\neth0 route\n'),
                    good.replace(b'IPV4_START\n', b'IPV4_START\nIfaceShadow fake route\n'),
                    good.replace(b'IPV6_END\n', b''),
                    good.replace(b'IPV4_END\nIPV6_START\n', b'IPV6_START\nIPV4_END\n'),
                    good.replace(b'MemTotal: 220532 kB', b'MemTotal: 0 kB'),
                    good.replace(b'MemTotal: 220532 kB', b'MemTotal: 262145 kB'),
                    good + good, good.replace(b'OPENBOX_123_DONE', b'missing')):
            with self.subTest(bad=bad), self.assertRaises((ValueError, IndexError)):
                lab.parse_witness(bad, nonce)

    def test_shell_canary_is_quoted_and_wait_interrupt_reaps_owned_group(self):
        self.assertIn(b"'/tmp/path with spaces/$(touch never)'", lab.guest_init('/tmp/path with spaces/$(touch never)', '123'))
        class FakeProcess:
            pid = 12345
            def __init__(self, failure): self.calls = 0; self.failure = failure
            def wait(self, timeout=None):
                self.calls += 1
                if self.calls == 1: raise self.failure
                return -9
            def poll(self): return None
        for failure, expected in ((KeyboardInterrupt(), KeyboardInterrupt),
                                  (subprocess.TimeoutExpired('vfkit', 30), ValueError)):
            process = FakeProcess(failure)
            with patch('lab.os.killpg') as kill, self.assertRaises(expected): lab.wait_owned(process)
            kill.assert_called_once_with(12345, lab.signal.SIGKILL)
            self.assertEqual(process.calls, 2)

    def test_real_signals_reap_owned_child(self):
        code = '''import signal,subprocess,sys,lab
def stop(sig,frame): raise InterruptedError()
signal.signal(signal.SIGTERM,stop)
signal.signal(signal.SIGINT,stop)
p=subprocess.Popen([sys.executable,"-c","import time; time.sleep(60)"], start_new_session=True)
print(p.pid,flush=True)
try: lab.wait_owned(p)
except InterruptedError: print("reaped",p.returncode,flush=True)
'''
        for sig in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(sig=sig):
                with subprocess.Popen(
                    [sys.executable, '-B', '-c', code],
                    cwd=Path(__file__).resolve().parent,
                    stdout=subprocess.PIPE,
                    text=True,
                ) as parent:
                    try:
                        child_pid = int(parent.stdout.readline().strip())
                        os.kill(parent.pid, sig)
                        output, _ = parent.communicate(timeout=5)
                        self.assertEqual(parent.returncode, 0)
                        self.assertIn('reaped -9', output)
                        with self.assertRaises(ProcessLookupError):
                            os.kill(child_pid, 0)
                    finally:
                        if parent.poll() is None:
                            parent.kill()
                            parent.wait()


if __name__ == '__main__':
    unittest.main()
