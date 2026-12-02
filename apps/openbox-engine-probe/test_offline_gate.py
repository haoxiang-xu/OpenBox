import json
from pathlib import Path
import subprocess
import tempfile
import sys
import unittest
from unittest.mock import patch

import offline_gate


class OfflineGateTests(unittest.TestCase):
    def test_good_reports_and_exact_node_path(self):
        calls = []
        def run(args, stdout, stderr):
            calls.append(args)
            engine = args[1]
            report = {'status': 'initialized_offline', 'engine': engine}
            if engine != 'codex-native':
                report['initialize'] = {'protocolVersion': 1, 'agentInfo': {
                    'name': '@agentclientprotocol/codex-acp' if engine == 'codex' else '@agentclientprotocol/claude-agent-acp',
                    'version': '2.12.1' if engine == 'codex' else '0.113.0'}}
            stdout.write(json.dumps(report).encode())
            return 0
        with patch('offline_gate.run_probe', side_effect=run):
            self.assertEqual(offline_gate.gate('/probe', '/stage')['status'], 'passed')
        self.assertEqual(calls[0][3], str(Path('/stage') / offline_gate.NODE_PATH))
        self.assertEqual([call[1] for call in calls], ['codex', 'claude', 'codex-native'])

    def test_fail_closed_on_bad_paths_failure_timeout_or_invalid_json(self):
        with self.assertRaises(ValueError): offline_gate.gate('relative', '/stage')
        for result in (1, subprocess.TimeoutExpired('probe', 35), 0):
            with self.subTest(result=result), patch('offline_gate.run_probe', side_effect=result if isinstance(result, Exception) else None, return_value=result):
                with self.assertRaises(ValueError): offline_gate.gate('/probe', '/stage')
    def test_timeout_sends_term_and_waits_for_bounded_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            marker = Path(directory) / 'finished'
            code = "import signal,time,pathlib,sys; signal.signal(signal.SIGTERM, lambda *_: (pathlib.Path(sys.argv[1]).write_text('cleaned'),sys.exit(0))); time.sleep(30)"
            with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
                with self.assertRaises(subprocess.TimeoutExpired):
                    offline_gate.run_probe([sys.executable, '-c', code, str(marker)], out, err, timeout=0.5, grace=3)
            self.assertEqual(marker.read_text(), 'cleaned')


if __name__ == '__main__':
    unittest.main()
