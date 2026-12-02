import hashlib
from contextlib import ExitStack
from types import SimpleNamespace
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import engine_readiness as probe


class ReadinessTests(unittest.TestCase):
    def test_typed_witness_and_wrong_nonce_or_result(self):
        data = b'OPENBOX_abc_BEGIN\nINTERFACES=lo\nCANARY=absent\nINITIALIZE=OK\nCHILD=observed\nSESSION=SessionOpened\nNOTIFICATIONS=2\nPROBE_EXIT=0\nOPENBOX_abc_END\n'
        self.assertEqual(probe.parse_witness(data, 'abc', 'SessionOpened')['session'], 'SessionOpened')
        for text, nonce, expected in [(data, 'wrong', 'SessionOpened'), (data, 'abc', 'AuthRequired'), (data + data, 'abc', 'SessionOpened'), (data.replace(b'CANARY=absent', b'CANARY=present'), 'abc', 'SessionOpened'), (data.replace(b'INITIALIZE=OK', b'INITIALIZE=OK\nINITIALIZE=Unexpected'), 'abc', 'SessionOpened'), (data.replace(b'NOTIFICATIONS=2', b'NOTIFICATIONS=130'), 'abc', 'SessionOpened'), (data.replace(b'NOTIFICATIONS=2', b'NOTIFICATIONS=02'), 'abc', 'SessionOpened'), (data.replace(b'OPENBOX_abc_BEGIN', b'TEMP_MARKER').replace(b'OPENBOX_abc_END', b'OPENBOX_abc_BEGIN').replace(b'TEMP_MARKER', b'OPENBOX_abc_END'), 'abc', 'SessionOpened')]:
            with self.assertRaises(ValueError): probe.parse_witness(text, nonce, expected)

    def test_asset_checks_digest_and_rejects_symlinks(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d); (root/'good').write_bytes(b'abc')
            expected=(3, hashlib.sha256(b'abc').hexdigest())
            probe.check_asset(root, 'good', expected)
            with self.assertRaises(ValueError): probe.check_asset(root, 'good', (3, '0'*64))
            (root/'link').symlink_to(root/'good')
            with self.assertRaises(ValueError): probe.check_asset(root, 'link', expected)
            with self.assertRaises(OSError): probe.check_asset(root, 'missing', expected)

    def test_guest_canary_path_is_shell_quoted(self):
        script = probe.guest_init('abc', "/private/tmp/a b'c")
        self.assertIn(b"'/private/tmp/a b'\"'\"'c'", script)

    def test_interruption_reaps_owned_vm_with_bounded_wait(self):
        class FakeProcess:
            pid = 424242
            def __init__(self): self.calls = []
            def wait(self, timeout):
                self.calls.append(timeout)
                if len(self.calls) == 1: raise InterruptedError('test')
                return -9
        fake = FakeProcess()
        decompressor = SimpleNamespace(eof=True, decompress=lambda _: b'x' * 56 + b'ARMd', flush=lambda: b'')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in {**probe.COMMON, **probe.ENGINES['claude']['files']}:
                p = root / name; p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(b'x')
            with ExitStack() as stack:
                stack.enter_context(patch.object(probe.lab, 'check_file'))
                stack.enter_context(patch.object(probe, 'check_asset'))
                stack.enter_context(patch.object(probe.lab, 'check_bytes'))
                stack.enter_context(patch.object(probe.lab, 'iso_members', return_value={'boot/vmlinuz-virt': b'x'*51832, 'boot/initramfs-virt': b'x'}))
                stack.enter_context(patch.object(probe.zlib, 'decompressobj', return_value=decompressor))
                stack.enter_context(patch.object(probe.gzip, 'decompress', return_value=b''))
                stack.enter_context(patch.object(probe.lab, 'selected_newc', return_value={}))
                stack.enter_context(patch.object(probe.lab, 'newc', return_value=b'x'))
                stack.enter_context(patch.object(probe.subprocess, 'Popen', return_value=fake))
                kill = stack.enter_context(patch.object(probe.os, 'killpg'))
                with self.assertRaises(InterruptedError): probe.run_readiness(Path('/vfkit'), Path('/iso'), root, 'claude')
                kill.assert_called_once_with(fake.pid, probe.signal.SIGKILL)
                self.assertEqual(fake.calls, [70, 5])

    def test_missing_asset_fails_before_vm(self):
        with tempfile.TemporaryDirectory() as d, patch.object(probe.lab, 'check_file') as check, patch.object(probe.subprocess, 'Popen') as spawn:
            check.side_effect = ValueError('mismatch')
            with self.assertRaises(ValueError): probe.run_readiness(Path('/vfkit'), Path('/iso'), Path(d), 'claude')
            spawn.assert_not_called()


if __name__ == '__main__': unittest.main()
