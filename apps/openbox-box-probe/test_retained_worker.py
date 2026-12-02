import unittest
import subprocess
import retained_worker as worker

class WorkerTests(unittest.TestCase):
    def test_fixed_guest_vocabulary(self):
        for engine in ('claude', 'codex'):
            script = worker.guest_probe(engine, 'abc').decode()
            self.assertEqual(subprocess.run(['/bin/sh', '-n'], input=script, text=True).returncode, 0)
            self.assertIn('session/new', script)
            self.assertNotIn('session/prompt', script)
            self.assertIn('STATUS abc', script)
            self.assertIn('CLOSE abc', script)
            self.assertLess(script.index('wait "$pid"'), script.index('CLOSED abc'))

    def test_duplicate_keys_rejected(self):
        import json
        with self.assertRaises(ValueError):
            json.loads('{"id":1,"id":2}', object_pairs_hook=worker.unique_pairs)

    def test_closed_environment_has_no_network_device(self):
        source = worker.guest_init('abc', '/host-only').decode()
        self.assertIn('/sys/class/net', source)
        self.assertIn('!= lo', source)
        self.assertNotIn('mount -t 9p', source)

if __name__ == '__main__': unittest.main()
