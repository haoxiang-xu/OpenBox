import importlib.util
import json
from pathlib import Path
import tempfile
import threading
import unittest
import urllib.request

spec = importlib.util.spec_from_file_location('codex_acp', Path(__file__).with_name('codex_acp.py'))
codex_acp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(codex_acp)


class CodexFixtureTest(unittest.TestCase):
    def test_fixture_stream_and_continuation(self):
        assets = Path('/tmp/openbox-c2-artifacts')
        if not assets.exists() or not codex_acp._NODE.exists():
            self.skipTest('pinned local artifacts unavailable')
        with tempfile.TemporaryDirectory() as directory:
            server, argv, env = codex_acp.create(Path(directory), assets, 'mcp__openbox_offline__sha256_bytes')
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                def response(items):
                    request = urllib.request.Request(
                        'http://127.0.0.1:%d/v1/responses' % server.server_port,
                        data=json.dumps({'input': items}).encode(),
                        headers={'Content-Type': 'application/json'})
                    with urllib.request.urlopen(request, timeout=5) as stream:
                        return stream.read().decode()
                first = response([{'role': 'user', 'content': 'test'}])
                self.assertIn('mcp__openbox_offline', first)
                self.assertIn('sha256_bytes', first)
                self.assertIn('YWJj', first)
                after = response([{'role': 'user', 'content': 'test'},
                                  {'type': 'function_call_output', 'output': 'ok'}])
                self.assertIn('tool request finished', after)
                again = response([{'role': 'user'}, {'type': 'function_call_output'}, {'role': 'user'}])
                self.assertIn('mcp__openbox_offline', again)
                self.assertIn('sha256_bytes', again)
                self.assertEqual(argv[0], '/usr/bin/sandbox-exec')
                self.assertEqual(env['HOME'], env['CODEX_HOME'])
                self.assertNotIn('OPENAI_API_KEY', env)
            finally:
                server.shutdown()
                server.server_close()


if __name__ == '__main__':
    unittest.main()
