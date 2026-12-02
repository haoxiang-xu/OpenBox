"""Exercise the private bootstrap record, including partial child output."""

import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import launcher


class BootstrapTest(unittest.TestCase):
    def test_complete_line_is_read_from_the_private_pipe(self):
        read_fd, write_fd = os.pipe()
        with os.fdopen(read_fd, "rb") as reader, os.fdopen(write_fd, "wb", buffering=0) as writer:
            record = b'{"endpoint":"http://127.0.0.1:12345","token":"fixture"}\n'
            writer.write(record)
            self.assertEqual(launcher.read_host_bootstrap(reader), record)

    def test_partial_record_times_out_while_writer_is_still_open(self):
        read_fd, write_fd = os.pipe()
        with os.fdopen(read_fd, "rb") as reader, os.fdopen(write_fd, "wb", buffering=0) as writer:
            writer.write(b'{"endpoint":')
            with patch.object(launcher, "BOOTSTRAP_TIMEOUT", 0.05):
                with self.assertRaisesRegex(RuntimeError, "did not finish"):
                    launcher.read_host_bootstrap(reader)

    def test_truncated_record_at_end_of_pipe_is_rejected(self):
        read_fd, write_fd = os.pipe()
        with os.fdopen(write_fd, "wb") as writer:
            writer.write(b'{"endpoint":')
        with os.fdopen(read_fd, "rb") as reader:
            with self.assertRaisesRegex(RuntimeError, "bounded bootstrap record"):
                launcher.read_host_bootstrap(reader)


if __name__ == "__main__":
    unittest.main()
