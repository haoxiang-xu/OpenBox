import unittest
import tmpfs_quota


class QuotaTests(unittest.TestCase):
    def test_exact_quota_witness(self):
        good = b'QUOTA_ab_START\nBEFORE=16:0:16\nWRITE=failed\nERROR=enospc\nAFTER=16:16:0\nQUOTA_ab_DONE\n'
        tmpfs_quota.check_quota(good, 'ab')
        for bad in (good.replace(b'ERROR=enospc', b'ERROR=unknown'), good.replace(b'AFTER=16:16:0', b'AFTER=32:16:16'), good + good):
            with self.subTest(bad=bad), self.assertRaises(ValueError): tmpfs_quota.check_quota(bad, 'ab')


if __name__ == '__main__':
    unittest.main()
