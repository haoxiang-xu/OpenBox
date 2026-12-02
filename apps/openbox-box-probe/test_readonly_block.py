import gzip
import hashlib
import stat
import unittest
from unittest.mock import patch

import lab
import readonly_block as block


class ReadonlyBlockTests(unittest.TestCase):
    def test_block_witness_requires_read_and_rejected_write(self):
        good = b'BLOCK_123_START\nDEVICE=present\nDATA=123\nRO=1\nWRITE=rejected\nBLOCK_123_DONE\n'
        block.block_witness(good, '123')
        for bad in (good.replace(b'WRITE=rejected', b'WRITE=unexpected_success'),
                    good.replace(b'DATA=123', b'DATA=other'), good.replace(b'RO=1', b'RO=0'),
                    good + good, good.replace(b'BLOCK_123_DONE', b'')):
            with self.subTest(bad=bad), self.assertRaises(ValueError): block.block_witness(bad, '123')

    def test_modules_must_be_unique_regular_and_pinned(self):
        expected = {'module': (1, hashlib.sha256(b'a').hexdigest())}
        with patch.object(block, 'MODULES', expected):
            self.assertEqual(block.modules_from_newc(gzip.decompress(lab.newc([('module', stat.S_IFREG, b'a')]))), {'module': b'a'})
            for entries in ([('module', stat.S_IFLNK, b'a')], [('module', stat.S_IFREG, b'x')],
                            [('module', stat.S_IFREG, b'a'), ('module', stat.S_IFREG, b'a')], []):
                with self.subTest(entries=entries), self.assertRaises(ValueError):
                    block.modules_from_newc(gzip.decompress(lab.newc(entries)))


if __name__ == '__main__':
    unittest.main()
