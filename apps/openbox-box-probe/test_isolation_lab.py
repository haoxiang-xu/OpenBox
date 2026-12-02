import json
import unittest
from unittest.mock import patch

import isolation_lab as isolation


class IsolationTests(unittest.TestCase):
    def test_only_exact_supported_guarantees_are_accepted(self):
        self.assertEqual(isolation.parse_request(json.dumps(isolation.CONTRACT).encode()), isolation.CONTRACT)
        for change in ({'network': 'nat'}, {'host_mounts': ['/tmp']}, {'credentials': True},
                       {'vfkit_sha256': 'bad'}, {'extra': 1}, {'memory_mib': 257}):
            request = {**isolation.CONTRACT, **change}
            with self.subTest(change=change), self.assertRaises(ValueError):
                isolation.parse_request(json.dumps(request).encode())
        with self.assertRaises(ValueError): isolation.parse_request(b'{"network":"none","network":"nat"}')

    def test_invalid_request_never_launches(self):
        with patch('isolation_lab.run_experiment') as run:
            with self.assertRaises(ValueError): isolation.handle(b'{"network":"nat"}', '/vfkit', '/iso')
            run.assert_not_called()

    def test_state_witness_rejects_oversharing(self):
        good = b'STATE_aa_START\nVALUE=aa\nPEER=absent\nSTATE_aa_DONE\n'
        isolation.check_state(good, 'aa')
        for bad in (good.replace(b'PEER=absent', b'PEER=present'), good.replace(b'VALUE=aa', b'VALUE=bb'), good + good):
            with self.subTest(bad=bad), self.assertRaises(ValueError): isolation.check_state(bad, 'aa')

    def test_egress_unknown_is_not_claimed_as_unreachable(self):
        self.assertEqual(isolation.check_egress(b'EGRESS_aa=unknown\n', 'aa'), 'unknown')
        self.assertEqual(isolation.check_egress(b'EGRESS_aa=unreachable\n', 'aa'), 'unreachable')
        for bad in (b'EGRESS_aa=route_exists\n', b'', b'EGRESS_aa=unknown\nEGRESS_aa=unknown\n'):
            with self.subTest(bad=bad), self.assertRaises(ValueError): isolation.check_egress(bad, 'aa')


if __name__ == '__main__':
    unittest.main()
