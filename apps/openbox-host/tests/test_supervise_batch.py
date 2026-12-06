"""Unit tests for supervise_batch.py ownership decisions (stdlib only, CI).

They drive the production `discover` and `Watch.status` with synthetic ps
tables: {pid: (pgid, rss_kb, start_time, ppid)}. Nothing is started or
signalled.
Run: python3 -B -m unittest apps/openbox-host/tests/test_supervise_batch.py
"""
import importlib.util
import tempfile
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location("supervise_batch", Path(__file__).resolve().parent / "supervise_batch.py")
sb = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sb)


class OwnershipTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.ledger = Path(self.dir.name) / "ledger.jsonl"
        self.ledger.write_text("")

    def tearDown(self):
        self.dir.cleanup()

    def host_watch(self):
        w = sb.Watch("host:main", 41001, 41001, "birth-A")
        w.members.add((41001, "birth-A"))
        return w

    def test_child_group_of_a_known_member_is_claimed(self):
        watches = [self.host_watch()]
        table = {41001: (41001, 10, "birth-A", 1), 42001: (42001, 10, "birth-C", 41001)}
        errors = []
        sb.discover(str(self.ledger), watches, table, errors)
        child = [w for w in watches if w.pgid == 42001]
        self.assertEqual(len(child), 1)
        self.assertEqual(child[0].status(table), "ours")
        self.assertEqual(errors, [])

    def test_recycled_parent_pid_claims_nothing(self):
        watches = [self.host_watch()]
        # 41001 is now another process (birth-B); its new group 42001 is not ours.
        table = {41001: (41001, 10, "birth-B", 1), 42001: (42001, 10, "birth-C", 41001)}
        sb.discover(str(self.ledger), watches, table, [])
        self.assertEqual([w.pgid for w in watches], [41001])
        self.assertEqual(watches[0].status(table), "unknown")

    def test_parent_moved_to_another_group_claims_nothing(self):
        watches = [self.host_watch()]
        table = {41001: (50000, 10, "birth-A", 1), 42001: (42001, 10, "birth-C", 41001)}
        sb.discover(str(self.ledger), watches, table, [])
        self.assertEqual([w.pgid for w in watches], [41001])

    def test_contradicted_leader_without_known_members_is_not_ours(self):
        w = sb.Watch("goose", 43001, 43001, "birth-G")
        table = {43001: (43001, 10, "birth-X", 1)}
        self.assertEqual(w.status(table), "unknown")
        table_ok = {43001: (43001, 10, "birth-G", 1)}
        self.assertEqual(w.status(table_ok), "ours")

    def test_unreadable_ledger_and_children_record_are_errors(self):
        errors = []
        sb.discover(str(Path(self.dir.name) / "missing.jsonl"), [], None, errors)
        self.assertTrue(any(e.startswith("ledger unreadable") for e in errors))
        profile = Path(self.dir.name) / "profile"
        profile.mkdir()
        (profile / "children.json").write_text("{not json")
        self.ledger.write_text('{"role":"host:x","pid":44001,"pgid":44001,"start_time":null,"profile_root":"%s"}\n' % profile)
        errors = []
        watches = []
        sb.discover(str(self.ledger), watches, None, errors)
        self.assertEqual([w.pgid for w in watches], [44001])
        self.assertTrue(any(e.startswith("children record unreadable") for e in errors))


if __name__ == "__main__":
    unittest.main()
