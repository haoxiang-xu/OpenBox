"""CI tests for mapping CoreToolkit refusals to worker errors (stdlib only).

The dicts below are the return shapes of the pinned Unchain coding backend
(commit 4276d71a811c1229915843bed60c5b3273dd74a4,
src/unchain/toolkits/builtin/core/coding_backend.py), transcribed with the
messages that backend formats. They are not produced here: CI has no Unchain.
The same refusals produced by the real CoreToolkit through the actual worker
are the "real CoreToolkit refusal" cases of
apps/openbox-host/tests/goose_dev_tools_actual.py.
Run: python3 -B -m unittest discover -s workers/python/tests
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from openbox_py_worker.tools import producer_refusal  # noqa: E402

W = "/ws/README.md"
REFUSALS = [
    # write(): existing file not read / partially read / changed (lines 356, 258-270)
    ({"error": "existing files must be fully read before write or edit", "path": W}, "denied"),
    ({"error": "file was only partially read; reread the full file before write or edit", "path": W}, "denied"),
    ({"error": "file changed since it was last read; reread the full file before write or edit", "path": W}, "denied"),
    # _resolve_absolute_path failures (lines 225, 339)
    ({"error": "path is outside all workspace roots", "path": "/etc/hosts"}, "denied"),
    ({"error": "path must be an absolute path", "path": "README.md"}, "invalid_arguments"),
    # write(): parent checks (lines 343-345)
    ({"error": "parent directory does not exist: /ws/missing", "path": "/ws/missing/x.txt"}, "invalid_arguments"),
    ({"error": "parent path is not a directory: /ws/README.md", "path": "/ws/README.md/x"}, "invalid_arguments"),
    # _read_text_file (lines 147-154)
    ({"error": "file not found: /ws/nope.txt"}, "invalid_arguments"),
    ({"error": "binary files are not supported by this tool", "path": W, "file_kind": "binary", "skipped": True}, "invalid_arguments"),
]


class RefusalTest(unittest.TestCase):
    def test_every_producer_refusal_shape_is_an_error(self):
        for result, code in REFUSALS:
            with self.subTest(result=result):
                err = producer_refusal(result)
                self.assertIsNotNone(err)
                self.assertEqual(err.code, code)
                self.assertEqual(err.message, result["error"])

    def test_successes_are_not_refusals(self):
        read_ok = {"path": W, "content": "1\tx", "start_line": 1, "end_line": 1, "total_lines": 1, "truncated": False}
        write_ok = {"path": W, "bytes_written": 2, "_diff": {"kind": "file_diff"}}
        for ok in (read_ok, write_ok, {"error": None, "path": W}, ["not", "a", "dict"], "text"):
            with self.subTest(ok=ok):
                self.assertIsNone(producer_refusal(ok))


if __name__ == "__main__":
    unittest.main()
