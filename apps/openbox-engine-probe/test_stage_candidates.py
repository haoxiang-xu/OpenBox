import hashlib
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
import zipfile
import stage_candidates as stage


class StageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def test_rejects_digest_and_size(self):
        p = self.root / 'x'; p.write_bytes(b'abc')
        with self.assertRaises(ValueError):
            stage.digest_file(p, {'size': 4, 'sha256': hashlib.sha256(b'abc').hexdigest()})
        with self.assertRaises(ValueError):
            stage.digest_file(p, {'size': 3, 'sha256': '0' * 64})

    def test_exact_tar_and_reject_extra_or_link(self):
        expected = {'package/a': ('out/a', 3, hashlib.sha256(b'abc').hexdigest())}
        for mode in ('ok', 'extra', 'link'):
            p = self.root / f'{mode}.tgz'
            with tarfile.open(p, 'w:gz') as t:
                info = tarfile.TarInfo('package/a')
                if mode == 'link':
                    info.type = tarfile.SYMTYPE; info.linkname = '../../escape'; t.addfile(info)
                else:
                    info.size = 3; t.addfile(info, io.BytesIO(b'abc'))
                if mode == 'extra':
                    t.addfile(tarfile.TarInfo('../escape'))
            dest = self.root / mode; dest.mkdir()
            if mode == 'ok':
                stage.unpack(p, {'members': expected}, dest)
                self.assertEqual((dest / 'out/a').read_bytes(), b'abc')
            else:
                with self.assertRaises(ValueError): stage.unpack(p, {'members': expected}, dest)

    def test_zip_symlink_and_wrong_member_digest_rejected(self):
        p = self.root / 'link.zip'
        with zipfile.ZipFile(p, 'w') as z:
            entry = zipfile.ZipInfo('link'); entry.create_system = 3
            entry.external_attr = (0o120777 << 16)
            z.writestr(entry, '../escape')
        with self.assertRaises(ValueError): stage.unpack(p, {'members': {'link': None}}, self.root)
        with self.assertRaises(ValueError):
            stage.copy_member(io.BytesIO(b'abc'), self.root / 'bad', 3, '0' * 64)

    def test_duplicate_zip_and_destination_never_overwritten(self):
        p = self.root / 'x.zip'
        with zipfile.ZipFile(p, 'w') as z:
            z.writestr('x', b'a'); z.writestr('x', b'a')
        with self.assertRaises(ValueError): stage.unpack(p, {'members': {'x': None}}, self.root)
        source = self.root / 'source'; source.mkdir()
        destination = self.root / 'destination'; destination.mkdir()
        (destination / 'keep').write_text('safe')
        with self.assertRaises(FileExistsError): stage.rename_noreplace(source, destination)
        self.assertEqual((destination / 'keep').read_text(), 'safe')

    def test_selective_node_tar_rejects_duplicate_link_size_and_digest(self):
        expected = {'node/bin/node': ('node/bin/node', 3, hashlib.sha256(b'abc').hexdigest()),
                    'node/LICENSE': ('node/LICENSE', 3, hashlib.sha256(b'xyz').hexdigest())}
        for mode in ('ok', 'duplicate', 'link', 'size', 'digest', 'missing'):
            archive = self.root / f'{mode}.tar.xz'
            with tarfile.open(archive, 'w:xz') as tar:
                extra = tarfile.TarInfo('node/npm-link'); extra.type = tarfile.SYMTYPE
                extra.linkname = '../../outside'; tar.addfile(extra)
                for name, data in [('node/bin/node', b'abc'), ('node/LICENSE', b'xyz')]:
                    if mode == 'missing' and name.endswith('LICENSE'): continue
                    info = tarfile.TarInfo(name)
                    if mode == 'link' and name.endswith('node'):
                        info.type = tarfile.SYMTYPE; info.linkname = '../../outside'; tar.addfile(info); continue
                    if mode == 'size' and name.endswith('node'): data = b'ab'
                    if mode == 'digest' and name.endswith('node'): data = b'bad'
                    info.size = len(data); tar.addfile(info, io.BytesIO(data))
                    if mode == 'duplicate' and name.endswith('node'): tar.addfile(info, io.BytesIO(data))
            dest = self.root / f'{mode}-dest'; dest.mkdir()
            if mode == 'ok':
                stage.unpack_selected_tar(archive, {'members': expected}, dest)
                self.assertEqual((dest / 'node/bin/node').read_bytes(), b'abc')
                self.assertFalse((dest / 'node/npm-link').exists())
            else:
                with self.assertRaises(ValueError): stage.unpack_selected_tar(archive, {'members': expected}, dest)


if __name__ == '__main__': unittest.main()
