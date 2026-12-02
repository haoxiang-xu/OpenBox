"""Check two distinct approvals through the real Host, HTTP and OpenTUI PTY."""

import argparse
import json
import os
from pathlib import Path
import signal
import time

from pty_smoke import F3, F4, F10, TIMEOUT, control, display_contains, fixture_host, operation_in, resize, terminal


F7 = b"\x1b[18~"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--bun", type=Path, required=True)
    options = parser.parse_args()

    with fixture_host(options.host.resolve()) as (_, record):
        bootstrap = json.loads(record)
        epoch = control(bootstrap, "negotiate")["epoch"]
        session = control(bootstrap, "open_session", epoch=epoch, expected_revision="1")
        scope = {field: session[field] for field in ("epoch", "session_id", "generation")}
        key = "g1-parallel-approvals"
        started = control(
            bootstrap, "submit", scope=scope, operation_key=key,
            expected_revision="1", text="Independent G1 approvals", scenario="parallel",
        )
        pending = operation_in(bootstrap, scope, 0, "awaiting_approval")
        assert pending["id"] == started["id"]
        first, second = pending["approvals"]
        assert first["id"] != second["id"]
        assert first["tool_call_id"] != second["tool_call_id"]

        with terminal(options.bun.resolve(), record) as (tty, slave, ui):
            resize(slave, 28, 160)
            ui.send_signal(signal.SIGWINCH)
            display_contains(tty, "F7 Next")
            os.write(tty, F7)
            display_contains(tty, "Approval 2/2")
            os.write(tty, F3)
            deadline = time.monotonic() + TIMEOUT
            while True:
                intermediate = control(bootstrap, "operation", scope=scope, operation_key=key)
                if intermediate["approvals"][1]["decision"] is not None:
                    break
                assert time.monotonic() < deadline, "F3 did not answer the selected approval."
                time.sleep(0.025)
            assert intermediate["id"] == started["id"]
            assert intermediate["state"] == "awaiting_approval"
            assert intermediate["effects"] == 0
            assert [approval["decision"] for approval in intermediate["approvals"]] == [None, "allow"]
            resize(slave, 28, 161)
            ui.send_signal(signal.SIGWINCH)
            display_contains(tty, "Approval 1/1")

            os.write(tty, F4)
            final = operation_in(bootstrap, scope, 0, "denied")
            assert final["id"] == started["id"] and final["effects"] == 1
            assert [approval["decision"] for approval in final["approvals"]] == ["deny", "allow"]
            assert [approval["tool_call_id"] for approval in final["approvals"]] == [
                first["tool_call_id"], second["tool_call_id"],
            ]
            receipt = control(bootstrap, "artifact", scope=scope, artifact_id=final["artifact_id"])
            assert receipt["id"] == final["artifact_id"]
            assert receipt["operation_id"] == started["id"]
            assert receipt["text"] == "Simulated fixture receipts: 1"
            display_contains(tty, "Effects: 1")
            os.write(tty, F10)
    print("PASS T02 real PTY: F7 selects the second approval and allow/deny settles one original effect")


if __name__ == "__main__":
    main()
