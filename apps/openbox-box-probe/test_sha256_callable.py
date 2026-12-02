import base64
import json
import unittest
import hashlib

import sha256_callable as call
import readonly_block


def request(payload=b'', identifier='req_1', fixture=None):
    return json.dumps({'request_id': identifier, 'fixture_digest': call.FIXTURE_DIGEST if fixture is None else fixture,
                       'input_base64': base64.b64encode(payload).decode()}).encode()


class RequestTests(unittest.TestCase):
    def test_fixture_digest_is_unchanged(self):
        self.assertEqual(call.FIXTURE_DIGEST, '27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726')

    def test_valid_fixture_with_bad_base64_or_extra_field_is_rejected(self):
        for obj in ({'request_id': 'id', 'fixture_digest': call.FIXTURE_DIGEST, 'input_base64': '!!!'},
                    {'request_id': 'id', 'fixture_digest': call.FIXTURE_DIGEST, 'input_base64': '', 'extra': True}):
            with self.subTest(obj=obj), self.assertRaises(ValueError):
                call.parse_request(json.dumps(obj).encode())

    def test_result_witness_matches_request_and_host_digest(self):
        digest = hashlib.sha256(b'abc').hexdigest()
        good = f'CALL_abc_START\nID=req_1\nDIGEST={digest}\nCALL_abc_DONE\n'.encode()
        self.assertEqual(readonly_block.callable_witness(good, 'abc', 'req_1', b'abc'), digest)
        for bad in (good.replace(b'ID=req_1', b'ID=wrong'), good.replace(digest.encode(), b'0' * 64),
                    good + good, good.replace(b'CALL_abc_DONE', b'')):
            with self.subTest(bad=bad[:40]), self.assertRaises(ValueError):
                readonly_block.callable_witness(bad, 'abc', 'req_1', b'abc')
    def test_empty_binary_and_boundary(self):
        for payload in (b'', b'\x00\xff\x80a', bytes(range(256)) * 16):
            self.assertEqual(call.parse_request(request(payload)), ('req_1', payload))

    def test_rejects_unbounded_invalid_and_unrecognized_requests(self):
        for bad in (request(b'x' * 4097), request(identifier='bad/id'), request(identifier=''),
                    request(fixture='0' * 64), b'{"request_id":"a","request_id":"b"}',
                    b'{"request_id":"a","fixture_digest":"x","input_base64":"x"}', b'x' * 6145):
            with self.subTest(bad=bad[:30]), self.assertRaises(ValueError): call.parse_request(bad)


if __name__ == '__main__':
    unittest.main()
