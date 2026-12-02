#!/usr/bin/env python3
"""Stage fixed C2 offline probe artifacts; never installs or runs an engine."""
import argparse
import base64
import ctypes
import errno
import hashlib
import os
from pathlib import Path
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.request
import zipfile

SPECS = {
    'claude-agent-acp-darwin-arm64.zip': {
        'url': 'https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.113.0/claude-agent-acp-darwin-arm64.zip',
        'size': 211570671, 'sha256': '68064a101b35cb4b671861270909435c083fdcd35701043394d6e376b192b482',
        'members': {'claude-agent-acp': ('claude-v0.113.0/claude-agent-acp', 92660610, 'bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9'),
                    'claude': ('claude-v0.113.0/claude', 381464176, '4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7')}},
    'codex-aarch64-apple-darwin.tar.gz': {
        'url': 'https://github.com/openai/codex/releases/download/rust-v0.172.0/codex-aarch64-apple-darwin.tar.gz',
        'size': 120160776, 'sha256': 'bd121f8abd6b28b3fc476da04a348e25a83e89eda19d39107f68f8e966053092',
        'members': {'codex-aarch64-apple-darwin': ('codex-v0.172.0/codex-aarch64-apple-darwin', 304630320, 'f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6')}},
    'codex-acp-2.12.1.tgz': {
        'url': 'https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp-2.12.1.tgz',
        'size': 441716, 'sha256': 'eb0823ed12856193624dd1aeaf293f4fe63d4d44ef82666a35a4567923986cce',
        'sri': 'sha512-4RGVK+bI2T7kkcfzj4hkmCtX1bVmoXB1nR2IXmzX9KVCXUY6cj9clHkyuGQBuIs2swr9Tf0AdWcY+5fQaYHpZQ==',
        'members': {'package/LICENSE': ('codex-acp-v2.12.1/LICENSE', 10760, '72ea310b40e1ee2c4aa61935d22065155c50bfde288b114c9cfd3e1fa34f8049'),
                    'package/README.md': ('codex-acp-v2.12.1/README.md', 6698, 'b31fe0bc2facb9b5d044222611c37cc9c87d7f77d8796d28fafc5b4741203bfa'),
                    'package/package.json': ('codex-acp-v2.12.1/package.json', 4123, 'be34d6726b7a181573f4cc2c8acd1617aeb4802cc9a716fdc4e5def4830a5fe1'),
                    'package/dist/index.js': ('codex-acp-v2.12.1/dist/index.js', 2295208, 'df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827')}},
}
NODE_NAME = 'node-v24.18.0-darwin-arm64.tar.xz'
NODE_PATH = 'node-v24.18.0-darwin-arm64/bin/node'
NODE_SPEC = {
    'url': 'https://nodejs.org/download/release/v24.18.0/' + NODE_NAME,
    'size': 27052608, 'sha256': '4477b9f78efb77744cf5eb57a0e9594dba66466b38b4e93fa9f35cb907a095a6',
    'members': {
        NODE_PATH: (NODE_PATH, 120965360, 'ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a'),
        'node-v24.18.0-darwin-arm64/LICENSE': ('node-v24.18.0-darwin-arm64/LICENSE', 157606, '148eacf7863ef4329224a29398623077200a27194aa075569faf4a0a85566ca5'),
    },
}


def digest_file(path, spec):
    if not path.is_file() or path.is_symlink() or path.stat().st_size != spec['size']:
        raise ValueError(f'archive size/type mismatch: {path.name}')
    h, h512 = hashlib.sha256(), hashlib.sha512()
    with path.open('rb') as source:
        while chunk := source.read(1024 * 1024):
            h.update(chunk); h512.update(chunk)
    if h.hexdigest() != spec['sha256']:
        raise ValueError(f'archive digest mismatch: {path.name}')
    if spec.get('sri') and 'sha512-' + base64.b64encode(h512.digest()).decode() != spec['sri']:
        raise ValueError(f'archive SRI mismatch: {path.name}')


def copy_member(source, target, size, digest):
    target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    h, total = hashlib.sha256(), 0
    with target.open('xb') as out:
        while chunk := source.read(min(1024 * 1024, size - total + 1)):
            total += len(chunk)
            if total > size:
                raise ValueError('member exceeds declared size')
            h.update(chunk); out.write(chunk)
    if total != size or h.hexdigest() != digest:
        raise ValueError('member size/digest mismatch')
    target.chmod(0o700 if target.name != 'index.js' else 0o600)


def unpack(path, spec, dest):
    expected = spec['members']
    is_zip = path.name.endswith('.zip')
    with (zipfile.ZipFile(path) if is_zip else tarfile.open(path, 'r:gz')) as archive:
        entries = archive.infolist() if is_zip else archive.getmembers()
        names = [e.filename if is_zip else e.name for e in entries]
        if len(names) != len(set(names)) or set(names) != set(expected):
            raise ValueError('archive members differ from whitelist')
        for entry, name in zip(entries, names):
            regular = stat.S_ISREG(entry.external_attr >> 16) if is_zip else entry.isfile()
            if not regular or name.startswith('/') or '..' in Path(name).parts:
                raise ValueError('unsafe archive member')
            selected = expected[name]
            if selected is None:
                continue
            output, size, digest = selected
            actual_size = entry.file_size if is_zip else entry.size
            if actual_size != size:
                raise ValueError('member size mismatch')
            with (archive.open(entry) if is_zip else archive.extractfile(entry)) as source:
                copy_member(source, dest / output, size, digest)


def unpack_selected_tar(path, spec, dest):
    """Extract only exact selected regular members; never materialize other entries."""
    with tarfile.open(path, 'r:xz') as archive:
        selected = {name: [] for name in spec['members']}
        for entry in archive:
            if entry.name in selected:
                selected[entry.name].append(entry)
        if any(len(entries) != 1 for entries in selected.values()):
            raise ValueError('selected archive members missing or duplicated')
        for name, entries in selected.items():
            entry = entries[0]
            output, size, digest = spec['members'][name]
            if not entry.isfile() or entry.size != size:
                raise ValueError('selected member type/size mismatch')
            with archive.extractfile(entry) as source:
                copy_member(source, dest / output, size, digest)
            if Path(output).name == 'LICENSE':
                (dest / output).chmod(0o600)


def rename_noreplace(src, dst):
    libc = ctypes.CDLL(None, use_errno=True)
    if sys.platform == 'darwin':
        fn = libc.renamex_np
        result = fn(os.fsencode(src), os.fsencode(dst), 0x00000004)  # RENAME_EXCL
    elif sys.platform.startswith('linux'):
        fn = libc.renameat2
        result = fn(-100, os.fsencode(src), -100, os.fsencode(dst), 1)  # RENAME_NOREPLACE
    else:
        raise RuntimeError('atomic no-replace rename unsupported')
    if result:
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err), str(dst))


def stage(output, archives=None, download=False, include_node=False):
    output = Path(output).absolute()
    if output.exists() or output.is_symlink():
        raise FileExistsError(errno.EEXIST, 'destination exists', str(output))
    if not output.parent.is_dir():
        raise ValueError('destination parent must exist')
    with tempfile.TemporaryDirectory(prefix='.openbox-c2-stage-', dir=output.parent) as temp:
        tmp = Path(temp); result = tmp / 'result'; result.mkdir(mode=0o700)
        specs = dict(SPECS)
        if include_node:
            specs[NODE_NAME] = NODE_SPEC
        for name, spec in specs.items():
            path = tmp / name
            if archives is not None:
                original = Path(archives) / name
                if original.is_symlink() or not original.is_file() or original.stat().st_size != spec['size']:
                    raise ValueError(f'archive size/type mismatch: {name}')
                with original.open('rb') as source, path.open('xb') as out:
                    total = 0
                    while chunk := source.read(1024 * 1024):
                        total += len(chunk)
                        if total > spec['size']:
                            raise ValueError('archive exceeds pinned size')
                        out.write(chunk)
            if download:
                with urllib.request.urlopen(spec['url'], timeout=60) as response, path.open('xb') as out:
                    total = 0
                    while chunk := response.read(1024 * 1024):
                        total += len(chunk)
                        if total > spec['size']:
                            raise ValueError('download exceeds pinned size')
                        out.write(chunk)
            digest_file(path, spec)
            if name == NODE_NAME:
                unpack_selected_tar(path, spec, result)
            else:
                unpack(path, spec, result)
        rename_noreplace(result, output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', help='new destination; must not already exist')
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--archives', help='directory containing the three pinned archives')
    source.add_argument('--download', action='store_true', help='fetch pinned public upstream archives')
    parser.add_argument('--include-node', action='store_true', help='also stage the pinned official Node binary and license')
    args = parser.parse_args()
    try:
        stage(args.output, archives=args.archives, download=args.download, include_node=args.include_node)
    except (OSError, ValueError, RuntimeError, tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f'staging failed: {error}\n')
    print(f'staged: {Path(args.output).absolute()}')
    if args.include_node:
        print(f'node: {Path(args.output).absolute() / NODE_PATH}')


if __name__ == '__main__':
    main()
