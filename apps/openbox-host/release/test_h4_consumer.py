"""H4 v1 answers produced by this candidate, read by the strict consumer.

The three files in h4-samples/ were written by the Host's own runtime-answer
code in the fixture test `gate_refuses_before_any_native_prompt`
(OPENBOX_H4_SAMPLES_DIR set), not edited by hand.
"""
import copy
import json
import unittest
from pathlib import Path

import h4_consumer as h4

HERE = Path(__file__).resolve().parent / 'h4-samples'


def sample(name):
    return json.loads((HERE / f'{name}.json').read_text())


class RealAnswers(unittest.TestCase):
    def check(self, name, expected):
        answer = sample(name)
        self.assertEqual(h4.read(answer, answer['chat_id'], answer['run_id']), expected)

    def test_plain_not_found(self):
        self.check('not-found', {'record': 'not_found', 'identity': None, 'dispatch': None,
                                 'adapter_cleanup_unconfirmed': False})

    def test_not_found_with_unconfirmed_cleanup(self):
        # Only the cleanup is unconfirmed; no identity and no dispatch claim.
        self.check('not-found-cleanup-unconfirmed',
                   {'record': 'not_found', 'identity': None, 'dispatch': None,
                    'adapter_cleanup_unconfirmed': True})

    def test_refused_with_unconfirmed_cleanup(self):
        self.check('refused-cleanup-unconfirmed',
                   {'record': 'found', 'identity': 'refused', 'dispatch': 'none',
                    'adapter_cleanup_unconfirmed': True})


class Strictness(unittest.TestCase):
    def rejects(self, answer):
        with self.assertRaises(h4.Invalid):
            h4.read(answer, answer.get('chat_id'), answer.get('run_id'))

    def test_unknown_fields(self):
        for name in ('not-found', 'not-found-cleanup-unconfirmed', 'refused-cleanup-unconfirmed'):
            answer = sample(name)
            self.rejects({**answer, 'extra': 1})
        answer = sample('refused-cleanup-unconfirmed')
        answer['identity']['extra'] = 1
        self.rejects(answer)
        answer = sample('not-found-cleanup-unconfirmed')
        answer['process']['started'] = True
        self.rejects(answer)

    def test_process_values_and_placement(self):
        answer = sample('not-found-cleanup-unconfirmed')
        for bad in ({'cleanup': 'confirmed'}, {}, {'cleanup': None}, 'unconfirmed'):
            self.rejects({**answer, 'process': bad})
        # Never next to a run record (verified or unconfirmed identity).
        verified = sample('refused-cleanup-unconfirmed')
        verified['identity'] = {'status': 'unconfirmed', 'reason': 'OPENBOX_RUNTIME_UNCONFIRMED'}
        verified['dispatch'] = {'status': 'unknown'}
        self.rejects(verified)
        del verified['process']
        self.assertEqual(h4.read(verified, verified['chat_id'], verified['run_id'])['identity'],
                         'unconfirmed')

    def test_other_chat_or_run(self):
        answer = sample('not-found-cleanup-unconfirmed')
        with self.assertRaises(h4.Invalid):
            h4.read(answer, 'another-chat', answer['run_id'])
        with self.assertRaises(h4.Invalid):
            h4.read(answer, answer['chat_id'], '0' * 32)

    def test_refused_never_dispatched(self):
        answer = copy.deepcopy(sample('refused-cleanup-unconfirmed'))
        answer['dispatch'] = {'status': 'unknown'}
        self.rejects(answer)


if __name__ == '__main__':
    unittest.main()
