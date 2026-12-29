"""Placeholder-input tests for H1 staging and every section 6.3 refusal code.

No real Host, Node or engine is used: small placeholder files stand in for
them, and the Node pins are replaced by the placeholder archive's own pins.
"""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stage_release as sr  # noqa: E402

COMMIT = 'a' * 40
RUN_ID = '123456789'


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Inputs:
    def __init__(self, root):
        self.root = Path(root)
        node = b'#!/bin/sh\necho placeholder node\n'
        archive = self.root / 'node-v24.18.0-darwin-arm64.tar.xz'
        with tarfile.open(archive, 'w:xz') as tar:
            info = tarfile.TarInfo('node-v24.18.0-darwin-arm64/bin/node')
            info.size, info.mode = len(node), 0o755
            tar.addfile(info, io.BytesIO(node))
        self.node_archive = archive
        self.pins = dict(sr.NODE, archive_size=archive.stat().st_size,
                         archive_sha256=sr.sha256(archive), size=len(node), sha256=digest(node))
        self.ci = self.root / 'ci'
        self.ci.mkdir()
        host = b'placeholder openbox-host'
        (self.ci / 'openbox-host').write_bytes(host)
        self.ci_manifest = {
            'schema': 'openbox.host-evidence.v1', 'status': 'passed',
            'source': {'repository': sr.REPOSITORY, 'commit': COMMIT, 'tree_clean': True},
            'ci': {'run_url': f'https://github.com/{sr.REPOSITORY}/actions/runs/{RUN_ID}'},
            'binary': {'path': 'openbox-host', 'sha256': digest(host)},
            'platform': {'arch': 'arm64'}, 'not_run_inside_tests': [],
        }
        self.write_ci()
        self.pdf = self.root / 'openbox-pdf-pages'
        self.pdf.write_bytes(b'placeholder pdf helper')
        self.engine = self.root / 'managed_bundle_manifest.json'
        self.engine.write_text('{"schema":"placeholder"}\n')
        self.out = self.root / 'out'

    def write_ci(self):
        (self.ci / 'MANIFEST.json').write_text(json.dumps(self.ci_manifest))

    def args(self, **override):
        values = dict(ci_bundle=str(self.ci), ci_run_id=RUN_ID, node_archive=str(self.node_archive),
                      pdf_helper=str(self.pdf), engine_manifest=str(self.engine), out=str(self.out))
        values.update(override)
        return SimpleNamespace(**values)


class StageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.inputs = Inputs(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def stage(self, **override):
        return sr.stage(self.inputs.args(**override), self.inputs.pins)

    def refused(self, code, fn, *args):
        with self.assertRaises(sr.Refused) as caught:
            fn(*args)
        self.assertEqual(caught.exception.code, code, str(caught.exception))

    def test_stage_writes_the_closed_manifest(self):
        bundle = self.stage()
        release = json.loads((bundle / sr.MANIFEST).read_text())
        self.assertEqual(sorted(os.listdir(bundle)),
                         sorted(['node', 'openbox-host', 'openbox-pdf-pages', sr.MANIFEST]))
        self.assertEqual(release['schema'], sr.SCHEMA)
        self.assertEqual(release['purpose'], sr.PURPOSE)
        self.assertEqual(release['host_source']['commit'], COMMIT)
        self.assertEqual(release['host_source']['ci_run_id'], RUN_ID)
        self.assertEqual(release['host_source']['ci_manifest_sha256'],
                         sr.sha256(self.inputs.ci / 'MANIFEST.json'))
        self.assertEqual([f['path'] for f in release['files']], list(sr.ROLES))
        self.assertEqual(release['engine_manifest']['sha256'], sr.sha256(self.inputs.engine))
        self.assertEqual(sr.verify(bundle, self.inputs.engine, self.inputs.pins), release)
        # The output is never overwritten.
        self.refused('stage_output_exists', self.stage)

    def test_stage_refuses_bad_inputs_and_writes_nothing(self):
        cases = [
            ('status', 'failed', 'stage_ci_manifest_invalid'),
            ('tree_clean', False, 'stage_ci_manifest_invalid'),
            ('commit', 'main', 'stage_ci_manifest_invalid'),
            ('not_run_inside_tests', [{'name': 'x'}], 'stage_ci_manifest_invalid'),
            ('binary_sha', '0' * 64, 'stage_ci_binary_digest_mismatch'),
        ]
        original = json.loads(json.dumps(self.inputs.ci_manifest))
        for key, value, code in cases:
            manifest = json.loads(json.dumps(original))
            if key in ('tree_clean', 'commit'):
                manifest['source'][key] = value
            elif key == 'binary_sha':
                manifest['binary']['sha256'] = value
            else:
                manifest[key] = value
            self.inputs.ci_manifest = manifest
            self.inputs.write_ci()
            self.refused(code, self.stage)
        self.inputs.ci_manifest = original
        self.inputs.write_ci()
        self.refused('stage_ci_run_id_invalid', lambda: self.stage(ci_run_id='0'))
        self.refused('stage_ci_manifest_invalid', lambda: self.stage(ci_run_id='99'))
        self.refused('stage_pdf_helper_missing', lambda: self.stage(pdf_helper=str(self.inputs.root / 'nope')))
        link = self.inputs.root / 'pdf-link'
        link.symlink_to(self.inputs.pdf)
        self.refused('stage_pdf_helper_missing', lambda: self.stage(pdf_helper=str(link)))
        bad = self.inputs.root / 'bad.json'
        bad.write_text('{')
        self.refused('stage_engine_manifest_invalid', lambda: self.stage(engine_manifest=str(bad)))
        wrong = self.inputs.root / 'node-v24.18.0-darwin-arm64.tar.xz.bak'
        shutil.copyfile(self.inputs.node_archive, wrong)
        self.refused('stage_node_archive_mismatch', lambda: self.stage(node_archive=str(wrong)))
        # The real pins refuse the placeholder archive.
        self.refused('stage_node_archive_mismatch',
                     lambda: sr.stage(self.inputs.args(), sr.NODE))
        self.assertFalse((self.inputs.out / 'openbox-acp').exists())
        self.assertEqual([p for p in self.inputs.out.iterdir()] if self.inputs.out.exists() else [], [])


class VerifyTests(unittest.TestCase):
    """Every plan section 6.3 refusal code, on a staged placeholder bundle."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.inputs = Inputs(self.tmp.name)
        self.bundle = sr.stage(self.inputs.args(), self.inputs.pins)
        self.release = json.loads((self.bundle / sr.MANIFEST).read_text())

    def tearDown(self):
        self.tmp.cleanup()

    def check(self, code, release=None, app_platform=sr.PLATFORM):
        if release is not None:
            (self.bundle / sr.MANIFEST).write_text(json.dumps(release))
        with self.assertRaises(sr.Refused) as caught:
            sr.verify(self.bundle, self.inputs.engine, self.inputs.pins, app_platform)
        self.assertEqual(caught.exception.code, code, str(caught.exception))

    def edited(self, edit):
        release = json.loads(json.dumps(self.release))
        edit(release)
        return release

    def test_manifest_level_refusals(self):
        self.check('release_platform_mismatch', app_platform={'os': 'darwin', 'arch': 'x86_64'})
        self.check('release_purpose_mismatch', self.edited(lambda r: r.update(purpose='qa-offline')))
        self.check('release_schema_unsupported', self.edited(lambda r: r.update(schema='openbox.release_bundle.v2')))
        invalid = [
            lambda r: r.update(extra=1),
            lambda r: r.pop('engine_manifest'),
            lambda r: r['files'].append(dict(r['files'][0])),
            lambda r: r['files'][1].update(path='../openbox-pdf-pages'),
            lambda r: r['files'][0].update(path='openbox-pdf-pages'),
            lambda r: r['files'][0].update(size='1'),
            lambda r: r['files'][0].update(origin=r['files'][2]['origin']),
            lambda r: r['files'][2].pop('origin'),
            lambda r: r['host_contract']['requires'].update(pupu_tools_cancel=0),
            lambda r: r['host_source'].update(commit='main'),
        ]
        for edit in invalid:
            self.check('release_manifest_invalid', self.edited(edit))
        (self.bundle / sr.MANIFEST).write_text('{')
        self.check('release_manifest_invalid')
        (self.bundle / sr.MANIFEST).unlink()
        self.check('release_manifest_missing')
        (self.bundle / sr.MANIFEST).symlink_to(self.inputs.engine)
        self.check('release_manifest_missing')

    def test_file_level_refusals(self):
        host = self.bundle / 'openbox-host'
        data = host.read_bytes()
        host.write_bytes(data + b'x')
        self.check('release_file_size_mismatch')
        host.write_bytes(bytes([data[0] ^ 1]) + data[1:])
        self.check('release_file_digest_mismatch')
        host.write_bytes(data)
        host.chmod(0o644)
        self.check('release_file_mode_mismatch')
        host.chmod(0o755)
        sr.verify(self.bundle, self.inputs.engine, self.inputs.pins)
        moved = self.bundle.parent / 'host-elsewhere'
        host.rename(moved)
        self.check('release_file_missing')
        host.symlink_to(moved)
        self.check('release_file_missing')
        host.unlink()
        moved.rename(host)
        self.inputs.engine.write_text('{"schema":"changed"}\n')
        self.check('release_engine_manifest_mismatch')


if __name__ == '__main__':
    unittest.main()
