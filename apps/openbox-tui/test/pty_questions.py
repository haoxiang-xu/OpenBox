"""Exercise question selection, separate approval, and Stop through the real UI."""

import argparse
import os
from pathlib import Path

from pty_regression import open_session
from pty_smoke import F3, F4, F5, F10, control, display_contains, fixture_host, operation_in, terminal


F8 = b"\x1b[19~"
F9 = b"\x1b[20~"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--bun", type=Path, required=True)
    options = parser.parse_args()

    with fixture_host(options.host.resolve()) as (_, record):
        bootstrap, scope = open_session(record)

        def submit(key):
            return control(
                bootstrap, "submit", scope=scope, operation_key=key,
                expected_revision=scope["generation"], text="A question before approval",
                scenario="question_then_approval",
            )

        started = submit("question-then-deny")
        waiting = operation_in(bootstrap, scope, 0, "awaiting_input")
        assert waiting["id"] == started["id"] and waiting["approvals"] == []
        with terminal(options.bun.resolve(), record) as (tty, _, _):
            display_contains(tty, "F9 Answer")
            os.write(tty, F3)
            display_contains(tty, "There is no pending approval to answer.")
            still_waiting = control(bootstrap, "operation", scope=scope, operation_key=started["key"])
            assert still_waiting["question"]["answer"] is None and still_waiting["effects"] == 0

            os.write(tty, F8)
            display_contains(tty, "2/2 · Details")
            os.write(tty, F9)
            pending = operation_in(bootstrap, scope, 0, "awaiting_approval")
            assert pending["id"] == started["id"] and pending["question"]["answer"] == "details"
            assert pending["approvals"][0]["decision"] is None and pending["effects"] == 0
            display_contains(tty, "F4 Deny")
            os.write(tty, F4)
            denied = operation_in(bootstrap, scope, 0, "denied")
            assert denied["effects"] == 0 and denied["artifact_id"] is None

            next_run = submit("question-then-stop")
            operation_in(bootstrap, scope, 1, "awaiting_input")
            display_contains(tty, "F9 Answer")
            os.write(tty, F5)
            cancelled = operation_in(bootstrap, scope, 1, "cancelled")
            assert cancelled["id"] == next_run["id"] and cancelled["question"]["answer"] is None
            assert cancelled["approvals"] == [] and cancelled["effects"] == 0
            os.write(tty, F10)
    print("PASS real PTY: Answer and Approve are independent; Stop cancels a waiting question")


if __name__ == "__main__":
    main()
