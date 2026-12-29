#!/usr/bin/env python3
"""H1 staging for the PuPu release bundle (macOS arm64), and its checker.

stage: lays out <out>/openbox-acp/ from a passed CI evidence bundle of one
fixed commit, the pinned Node archive, the PDF helper and the engine manifest,
then writes openbox-acp/openbox-release.json (openbox.release_bundle.v1).
Every input is checked first; any mismatch refuses and nothing is written.

verify: checks a staged openbox-acp/ the way PuPu Main does before starting
the Host (plan section 6.3) and prints the refusal code, or "ok".

Never downloads, installs or runs an engine. Standard library only.

  stage_release.py stage --ci-bundle DIR --ci-run-id N --node-archive TAR_XZ
                         --pdf-helper FILE --engine-manifest FILE --out DIR
  stage_release.py verify --bundle DIR/openbox-acp --engine-manifest FILE
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import sys
import tarfile
import tempfile

SCHEMA = 'openbox.release_bundle.v1'
PURPOSE = 'pupu-release'
PLATFORM = {'os': 'darwin', 'arch': 'arm64'}
REPOSITORY = 'haoxiang-xu/OpenBox'
CI_WORKFLOW = '.github/workflows/ci.yml'
HOST_CONTRACT = {
    'capabilities': 'openbox.offline.capabilities.v1',
    'requires': {'pupu_tools_multiturn': True, 'pupu_tools_cancel': 1},
    'question_capabilities': 'openbox.offline.question-capabilities.v1',
}
NODE = {
    'archive': 'node-v24.18.0-darwin-arm64.tar.xz',
    'archive_size': 27052608,
    'archive_sha256': '4477b9f78efb77744cf5eb57a0e9594dba66466b38b4e93fa9f35cb907a095a6',
    'member': 'node-v24.18.0-darwin-arm64/bin/node',
    'size': 120965360,
    'sha256': 'ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a',
}
ROLES = {'openbox-host': 'host', 'openbox-pdf-pages': 'media_helper', 'node': 'runtime'}
MANIFEST = 'openbox-release.json'
HEX64 = re.compile(r'[0-9a-f]{64}\Z')
HEX40 = re.compile(r'[0-9a-f]{40}\Z')


class Refused(Exception):
    """A refusal with a stable code (plan section 6.3, or stage_*)."""

    def __init__(self, code, detail=''):
        super().__init__(f'{code}: {detail}' if detail else code)
        self.code = code


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as source:
        while chunk := source.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def regular(path, code, base=None):
    """A regular file with no symlink component below `base` (default: the
    file's own directory, so only the file itself is checked)."""
    path = Path(os.path.abspath(path))
    base = Path(os.path.abspath(base)) if base is not None else path.parent
    if base not in path.parents:
        raise Refused(code, f'{path} is outside {base}')
    current = base
    for part in path.relative_to(base).parts:
        current = current / part
        try:
            mode = os.lstat(current).st_mode
        except FileNotFoundError:
            raise Refused(code, str(path)) from None
        if stat.S_ISLNK(mode):
            raise Refused(code, f'symlink component {current}')
    if not stat.S_ISREG(os.lstat(path).st_mode):
        raise Refused(code, f'not a regular file {path}')
    return path


def ci_source(bundle, run_id):
    """Provenance of the Host binary: a passed CI evidence bundle."""
    if not re.fullmatch(r'[1-9][0-9]*', run_id):
        raise Refused('stage_ci_run_id_invalid', run_id)
    manifest_path = regular(Path(bundle) / 'MANIFEST.json', 'stage_ci_manifest_missing')
    binary = regular(Path(bundle) / 'openbox-host', 'stage_ci_binary_missing')
    try:
        manifest = json.loads(manifest_path.read_text())
    except ValueError:
        raise Refused('stage_ci_manifest_invalid') from None
    source, built, ci = manifest.get('source') or {}, manifest.get('binary') or {}, manifest.get('ci') or {}
    checks = [
        (manifest.get('schema') == 'openbox.host-evidence.v1', 'schema'),
        (manifest.get('status') == 'passed', 'status is not passed'),
        (source.get('repository') == REPOSITORY, 'repository'),
        (isinstance(source.get('commit'), str) and HEX40.match(source['commit']), 'commit'),
        (source.get('tree_clean') is True, 'tree not clean'),
        (built.get('path') == 'openbox-host', 'binary path'),
        (isinstance(built.get('sha256'), str) and HEX64.match(built['sha256']), 'binary digest'),
        ((manifest.get('platform') or {}).get('arch') == 'arm64', 'platform'),
        (str(ci.get('run_url', '')).endswith(f'/actions/runs/{run_id}'), 'run id'),
        (not manifest.get('not_run_inside_tests'), 'NOT_RUN inside tests'),
    ]
    for ok, what in checks:
        if not ok:
            raise Refused('stage_ci_manifest_invalid', what)
    if sha256(binary) != built['sha256']:
        raise Refused('stage_ci_binary_digest_mismatch')
    return binary, {
        'repository': REPOSITORY,
        'commit': source['commit'],
        'ci_workflow': CI_WORKFLOW,
        'ci_run_id': run_id,
        'ci_manifest_sha256': sha256(manifest_path),
        'ci_binary_sha256': built['sha256'],
    }


def extract_node(archive, into, pins=NODE):
    archive = regular(archive, 'stage_node_archive_missing')
    if archive.name != pins['archive'] or archive.stat().st_size != pins['archive_size'] \
            or sha256(archive) != pins['archive_sha256']:
        raise Refused('stage_node_archive_mismatch')
    with tarfile.open(archive, 'r:xz') as tar:
        member = tar.getmember(pins['member'])
        if not member.isreg() or member.size != pins['size']:
            raise Refused('stage_node_member_mismatch')
        target = Path(into) / 'node'
        with tar.extractfile(member) as source, open(target, 'xb') as out:
            shutil.copyfileobj(source, out)
    if sha256(target) != pins['sha256']:
        raise Refused('stage_node_member_mismatch')
    return target


def stage(args, node_pins=NODE):
    out = Path(args.out)
    if (out / 'openbox-acp').exists():
        raise Refused('stage_output_exists', str(out / 'openbox-acp'))
    binary, host_source = ci_source(args.ci_bundle, args.ci_run_id)
    pdf = regular(args.pdf_helper, 'stage_pdf_helper_missing')
    engine = regular(args.engine_manifest, 'stage_engine_manifest_missing')
    try:
        json.loads(engine.read_text())
    except ValueError:
        raise Refused('stage_engine_manifest_invalid') from None
    out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix='.openbox-acp-', dir=out))
    try:
        extract_node(args.node_archive, work, node_pins)
        shutil.copyfile(binary, work / 'openbox-host')
        shutil.copyfile(pdf, work / 'openbox-pdf-pages')
        files = []
        for path, role in ROLES.items():
            target = work / path
            target.chmod(0o755)
            entry = {'path': path, 'size': target.stat().st_size, 'sha256': sha256(target),
                     'executable': True, 'role': role}
            if path == 'node':
                entry['origin'] = {'archive': node_pins['archive'],
                                   'archive_sha256': node_pins['archive_sha256'],
                                   'member': node_pins['member']}
            files.append(entry)
        if files[0]['sha256'] != host_source['ci_binary_sha256']:
            raise Refused('stage_ci_binary_digest_mismatch', 'copy')
        release = {
            'schema': SCHEMA,
            'purpose': PURPOSE,
            'platform': dict(PLATFORM),
            'host_contract': json.loads(json.dumps(HOST_CONTRACT)),
            'host_source': host_source,
            'files': files,
            'engine_manifest': {'path': 'managed_bundle_manifest.json', 'sha256': sha256(engine)},
        }
        (work / MANIFEST).write_text(json.dumps(release, indent=2) + '\n')
        verify(work, engine, node_pins)
        work.rename(out / 'openbox-acp')
    except BaseException:
        shutil.rmtree(work, ignore_errors=True)
        raise
    return out / 'openbox-acp'


def closed(value, keys):
    return isinstance(value, dict) and set(value) == set(keys)


def verify(bundle, engine_manifest, node_pins=NODE, app_platform=PLATFORM):
    """PuPu Main's pre-launch checks (plan section 6.3), in order."""
    bundle = Path(bundle)
    path = regular_or(bundle / MANIFEST, 'release_manifest_missing', bundle)
    try:
        release = json.loads(path.read_text())
    except ValueError:
        raise Refused('release_manifest_invalid', 'not JSON') from None
    top = ['schema', 'purpose', 'platform', 'host_contract', 'host_source', 'files', 'engine_manifest']
    if not closed(release, top):
        raise Refused('release_manifest_invalid', 'keys')
    if release['schema'] != SCHEMA:
        raise Refused('release_schema_unsupported')
    source = release['host_source']
    files = release['files']
    shape = [
        isinstance(release['purpose'], str),
        closed(release['platform'], ['os', 'arch']),
        release['host_contract'] == HOST_CONTRACT,
        closed(source, ['repository', 'commit', 'ci_workflow', 'ci_run_id',
                        'ci_manifest_sha256', 'ci_binary_sha256'])
        and source['repository'] == REPOSITORY and source['ci_workflow'] == CI_WORKFLOW
        and isinstance(source['commit'], str) and HEX40.match(source['commit'])
        and isinstance(source['ci_run_id'], str) and re.fullmatch(r'[1-9][0-9]*', source['ci_run_id'])
        and all(isinstance(source[k], str) and HEX64.match(source[k])
                for k in ('ci_manifest_sha256', 'ci_binary_sha256')),
        closed(release['engine_manifest'], ['path', 'sha256'])
        and release['engine_manifest']['path'] == 'managed_bundle_manifest.json'
        and isinstance(release['engine_manifest']['sha256'], str)
        and HEX64.match(release['engine_manifest']['sha256']),
        isinstance(files, list) and len(files) == len(ROLES),
    ]
    if not all(shape):
        raise Refused('release_manifest_invalid', 'shape')
    seen = set()
    for entry in files:
        base = ['path', 'size', 'sha256', 'executable', 'role']
        ok = (closed(entry, base + ['origin']) if isinstance(entry, dict) and 'origin' in entry
              else closed(entry, base))
        ok = ok and entry['path'] in ROLES and entry['path'] not in seen \
            and entry['role'] == ROLES[entry['path']] \
            and type(entry['size']) is int and entry['size'] > 0 \
            and isinstance(entry['sha256'], str) and HEX64.match(entry['sha256']) \
            and type(entry['executable']) is bool
        if ok and entry['path'] == 'node':
            ok = entry.get('origin') == {'archive': node_pins['archive'],
                                         'archive_sha256': node_pins['archive_sha256'],
                                         'member': node_pins['member']}
        elif ok:
            ok = 'origin' not in entry
        if not ok:
            raise Refused('release_manifest_invalid', f'file entry {entry!r:.80}')
        seen.add(entry['path'])
    if release['purpose'] != PURPOSE:
        raise Refused('release_purpose_mismatch')
    if release['platform'] != app_platform:
        raise Refused('release_platform_mismatch')
    for entry in files:
        target = regular_or(bundle / entry['path'], 'release_file_missing', bundle)
        if target.stat().st_size != entry['size']:
            raise Refused('release_file_size_mismatch', entry['path'])
        if sha256(target) != entry['sha256']:
            raise Refused('release_file_digest_mismatch', entry['path'])
        if bool(target.stat().st_mode & 0o111) != entry['executable']:
            raise Refused('release_file_mode_mismatch', entry['path'])
    engine = regular_or(engine_manifest, 'release_engine_manifest_mismatch')
    if sha256(engine) != release['engine_manifest']['sha256']:
        raise Refused('release_engine_manifest_mismatch')
    return release


def regular_or(path, code, base=None):
    try:
        return regular(path, code, base)
    except Refused as refused:
        raise Refused(code, str(refused)) from None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    sub = parser.add_subparsers(dest='command', required=True)
    s = sub.add_parser('stage')
    for flag in ('--ci-bundle', '--ci-run-id', '--node-archive', '--pdf-helper',
                 '--engine-manifest', '--out'):
        s.add_argument(flag, required=True)
    v = sub.add_parser('verify')
    v.add_argument('--bundle', required=True)
    v.add_argument('--engine-manifest', required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == 'stage':
            staged = stage(args)
            print(json.dumps({'ok': True, 'bundle': str(staged),
                              'manifest_sha256': sha256(staged / MANIFEST)}))
        else:
            verify(args.bundle, args.engine_manifest)
            print(json.dumps({'ok': True}))
    except Refused as refused:
        print(json.dumps({'ok': False, 'code': refused.code, 'detail': str(refused)}))
        return 2
    return 0


if __name__ == '__main__':
    sys.exit(main())
