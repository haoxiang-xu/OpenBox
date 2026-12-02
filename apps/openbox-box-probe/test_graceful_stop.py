import unittest
import graceful_stop as stop


class FrameTests(unittest.TestCase):
    def test_exact_frame_and_pid_required(self):
        self.assertEqual(stop.validate_frame(b'READY_abc:12\r', 'abc', 'READY'), 12)
        for line in (b'READY_wrong:12', b'READY_abc:0', b'READY_abc:12 extra', b'CLEAN_abc:12'):
            with self.subTest(line=line), self.assertRaises(ValueError):
                stop.validate_frame(line, 'abc', 'READY')


if __name__ == '__main__':
    unittest.main()
