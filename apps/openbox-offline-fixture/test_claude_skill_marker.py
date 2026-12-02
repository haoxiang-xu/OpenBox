"""Redacted offline fixture classification; not a security/authorization test."""
import unittest
from claude_acp import latest_user_has_qa_skill

HEADER = ('Read-only skill snapshot\nName: QA\nSource: skillpack/skillpack.qa\n'
          'Revision: sha256:' + '1' * 64 + '\n\n')
MARKER = 'PUPU_QA_READONLY_SKILL_v1'

def message(text, role='user'):
    return {'role': role, 'content': [{'type': 'text', 'text': text}]}

class ClaudeSkillFixtureTest(unittest.TestCase):
    def test_separate_and_merged_valid_header_are_seen(self):
        self.assertTrue(latest_user_has_qa_skill([message(HEADER + MARKER)]))
        self.assertTrue(latest_user_has_qa_skill([message('ordinary request\n' + HEADER + MARKER)]))
    def test_marker_alone_historic_or_wrong_revision_not_seen(self):
        self.assertFalse(latest_user_has_qa_skill([message(MARKER)]))
        self.assertFalse(latest_user_has_qa_skill([message(HEADER + MARKER),message('next turn')]))
        self.assertFalse(latest_user_has_qa_skill([message(HEADER + MARKER, 'assistant')]))
        self.assertFalse(latest_user_has_qa_skill([message(HEADER.replace('sha256:', 'other:') + MARKER)]))
        self.assertFalse(latest_user_has_qa_skill([message(MARKER+'\n'+HEADER)]))

if __name__ == '__main__': unittest.main()
