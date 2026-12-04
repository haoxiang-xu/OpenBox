#!/usr/bin/env python3
"""Negative tests for verify_evidence.py: every kind of missing or inconsistent
evidence must fail qualification, and a complete bundle must pass.

Builds synthetic bundles against this repository's own checkout, so it runs
anywhere (no macOS, Host build or engines needed):

    python3 -m unittest discover -s .github/ci -p 'test_*.py'
"""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
spec = importlib.util.spec_from_file_location('verify_evidence', HERE / 'verify_evidence.py')
ve = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ve)


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def git(*args):
    return subprocess.run(['git', *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout


def listed_tests():
    return sorted(l.strip()[:-3] for l in (HERE / 'host-offline-tests.txt').read_text().splitlines()
                  if l.strip() and not l.lstrip().startswith('#'))


MATCH = 'cold_recovery|cold_resume'  # the workflow's REPEAT_MATCH


class VerifyEvidence(unittest.TestCase):
    def build(self, repeat=1, repeat_match=MATCH):
        """A complete, valid bundle for the current checkout."""
        d = Path(tempfile.mkdtemp(prefix='evidence-test-'))
        self.addCleanup(shutil.rmtree, d)
        (d / 'logs').mkdir()
        (d / 'openbox-host').write_bytes(b'host binary')
        results = []
        for name in ve.expected_steps(listed_tests(), repeat, repeat_match):
            (d / 'logs' / f'{name}.log').write_text(f'$ {name}\nok\n')
            results.append({'name': name, 'status': 'PASS', 'exit': 0, 'seconds': 1.0,
                            'log': f'logs/{name}.log'})
        files = {p: sha256(ROOT / p) for p in git('ls-files').splitlines()
                 if p.startswith(ve.SOURCE_PREFIXES) and (ROOT / p).is_file()}
        self.manifest = {
            'schema': 'openbox.host-evidence.v1', 'status': 'passed',
            'source': {'commit': git('rev-parse', 'HEAD').strip(), 'tree_clean': True,
                       'files_sha256': files},
            'ci': {'repeat': repeat, 'repeat_match': repeat_match},
            'binary': {'sha256': sha256(d / 'openbox-host'),
                       'rustc': f'rustc {ve.pinned_rustc(ROOT)} (0000000 2026-01-01)'},
            'platform': {'os': '26.7.2', 'arch': 'arm64'},
            'results': results,
        }
        self.bundle = d
        self.write()
        return d

    def write(self):
        (self.bundle / 'MANIFEST.json').write_text(json.dumps(self.manifest))

    def verdict(self, **kw):
        lines = []
        ok, checks = ve.verify(self.bundle, ROOT, out=lines.append, **kw)
        return ok, checks, '\n'.join(lines)

    def stress(self, **kw):
        return self.verdict(expected_repeat=3, expected_repeat_match=MATCH, **kw)

    def assertFails(self, check, **kw):
        ok, checks, report = self.verdict(**kw)
        self.assertFalse(ok, report)
        self.assertFalse(checks[check], report)

    def test_complete_bundle_passes(self):
        self.build()
        ok, _, report = self.verdict(expected=self.manifest['source']['commit'], expected_repeat=1)
        self.assertTrue(ok, report)

    def test_complete_stress_bundle_passes(self):
        self.build(repeat=3)
        ok, _, report = self.stress()
        self.assertTrue(ok, report)

    def test_missing_mandatory_steps_fail(self):
        for step in ve.MANDATORY:
            with self.subTest(step=step):
                self.build()
                self.manifest['results'] = [r for r in self.manifest['results'] if r['name'] != step]
                self.write()
                self.assertFails('steps are exactly the expected set')

    def test_all_cargo_steps_removed_fails(self):
        self.build()
        self.manifest['results'] = [r for r in self.manifest['results'] if r['name'] not in ve.MANDATORY]
        self.write()
        self.assertFails('steps are exactly the expected set')

    def test_missing_offline_test_fails(self):
        self.build()
        self.manifest['results'] = [r for r in self.manifest['results'] if r['name'] != 'pupu_chat_acp_offline']
        self.write()
        self.assertFails('steps are exactly the expected set')

    def test_duplicated_row_fails(self):
        self.build()
        self.manifest['results'].append(copy.deepcopy(self.manifest['results'][0]))
        self.write()
        self.assertFails('steps are exactly the expected set')

    def test_unexpected_row_fails(self):
        self.build()
        self.manifest['results'].append({'name': 'ghost_offline', 'status': 'PASS', 'exit': 0,
                                         'log': 'logs/fmt.log'})
        self.write()
        self.assertFails('steps are exactly the expected set')

    def test_missing_stress_repetition_fails(self):
        self.build(repeat=3)
        self.manifest['results'] = [r for r in self.manifest['results']
                                    if r['name'] != 'generic_cold_recovery_stop_offline.repeat3']
        self.write()
        self.assertFails('steps are exactly the expected set', expected_repeat=3, expected_repeat_match=MATCH)

    def test_declared_repeat_lower_than_requested_fails(self):
        self.build(repeat=1)
        self.assertFails('repeat count is as requested', expected_repeat=3, expected_repeat_match=MATCH)
        self.assertFails('steps are exactly the expected set', expected_repeat=3, expected_repeat_match=MATCH)

    def test_bundle_declaring_narrower_repeat_scope_fails(self):
        # The bundle claims 3 repetitions but a scope that matches nothing, so
        # every offline test ran once. The scope must come from the workflow.
        self.build(repeat=3, repeat_match='matches-nothing')
        self.assertFails('repeat scope is as requested', expected_repeat=3, expected_repeat_match=MATCH)
        self.assertFails('steps are exactly the expected set', expected_repeat=3, expected_repeat_match=MATCH)

    def test_stress_bundle_without_requested_stress_fails(self):
        self.build(repeat=3)
        self.assertFails('repeat count is as requested')

    def test_missing_logs_directory_fails(self):
        self.build()
        shutil.rmtree(self.bundle / 'logs')
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_empty_log_fails(self):
        self.build()
        (self.bundle / 'logs' / 'clippy.log').write_text('')
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_log_path_outside_bundle_fails(self):
        self.build()
        self.manifest['results'][0]['log'] = 'logs/../MANIFEST.json'
        self.write()
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_whitespace_only_log_fails(self):
        self.build()
        (self.bundle / 'logs' / 'fmt.log').write_text('\n')
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_rows_sharing_one_log_fail(self):
        self.build()
        for r in self.manifest['results']:
            r['log'] = 'logs/fmt.log'
        self.write()
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_exit_not_an_integer_fails(self):
        for value in (False, '0', None, 0.0):
            with self.subTest(exit=value):
                self.build()
                self.manifest['results'][1]['exit'] = value
                self.write()
                self.assertFails('every row PASS, exit 0, raw log present')

    def test_leaked_process_group_fails(self):
        self.build()
        self.manifest['results'][3]['leaked_process_group'] = True
        self.write()
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_pass_with_nonzero_exit_fails(self):
        self.build()
        self.manifest['results'][1]['exit'] = 1
        self.write()
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_failed_row_fails(self):
        self.build()
        self.manifest['results'][2]['status'] = 'TIMEOUT'
        self.write()
        self.assertFails('every row PASS, exit 0, raw log present')

    def test_incomplete_status_fails(self):
        self.build()
        self.manifest['status'] = 'incomplete'
        self.write()
        self.assertFails('status is passed')

    def test_other_schema_fails(self):
        self.build()
        self.manifest['schema'] = 'openbox.host-evidence.v0'
        self.write()
        self.assertFails('schema is v1')

    def test_dirty_tree_fails(self):
        self.build()
        self.manifest['source']['tree_clean'] = False
        self.write()
        self.assertFails('producer tree was clean')

    def test_unpinned_rustc_fails(self):
        self.build()
        self.manifest['binary']['rustc'] = 'rustc 1.99.0 (0000000 2026-01-01)'
        self.write()
        self.assertFails('rustc is the pinned toolchain')

    def test_missing_binary_fails(self):
        self.build()
        (self.bundle / 'openbox-host').unlink()
        self.assertFails('binary present')

    def test_checkout_not_manifest_commit_fails(self):
        self.build()
        self.manifest['source']['commit'] = '0' * 40
        self.write()
        self.assertFails('checkout is the manifest commit')

    def test_empty_offline_list_fails(self):
        self.build()
        original = ve.listed_offline_tests
        ve.listed_offline_tests = lambda src: set()
        self.addCleanup(setattr, ve, 'listed_offline_tests', original)
        self.assertFails('offline test list is non-empty')

    def test_binary_mismatch_fails(self):
        self.build()
        (self.bundle / 'openbox-host').write_bytes(b'other binary')
        self.assertFails('binary sha256 matches manifest')

    def test_source_digest_mismatch_fails(self):
        self.build()
        self.manifest['source']['files_sha256']['Cargo.lock'] = '0' * 64
        self.write()
        self.assertFails('source digests match checkout')

    def test_source_file_omitted_fails(self):
        self.build()
        del self.manifest['source']['files_sha256']['Cargo.toml']
        self.write()
        self.assertFails('source digests match checkout')

    def test_wrong_commit_fails(self):
        self.build()
        self.assertFails('commit matches expected', expected='0' * 40)

    def test_other_platform_fails(self):
        self.build()
        self.manifest['platform'] = {'os': 'Linux-6.1-x86_64', 'arch': 'x86_64'}
        self.write()
        self.assertFails('platform is macOS arm64')


if __name__ == '__main__':
    unittest.main()
