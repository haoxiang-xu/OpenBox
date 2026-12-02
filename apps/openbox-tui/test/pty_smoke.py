"""Verify the real Bun/OpenTUI application against the independent Host via a PTY."""

import argparse
import contextlib
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import sys
import termios
import time
import urllib.request
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from launcher import attach_ui, fixture_host

TIMEOUT = 8
F2 = b"\x1bOQ"
F3 = b"\x1bOR"
F4 = b"\x1bOS"
F5 = b"\x1b[15~"
F10 = b"\x1b[21~"


def control(bootstrap, kind, **fields):
    request_id = str(uuid.uuid4())
    request = urllib.request.Request(
        f"{bootstrap['endpoint']}/v1/control",
        data=json.dumps({
            "version": {"major": 1, "minor": 0},
            "request_id": request_id,
            "command": {"type": kind, **fields},
        }).encode(),
        headers={
            "authorization": f"Bearer {bootstrap['token']}",
            "content-type": "application/json",
        },
        method="POST",
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=2) as response:
        reply = json.load(response)
    assert reply["request_id"] == request_id
    return reply["result"]


@contextlib.contextmanager
def terminal(bun, bootstrap):
    master, slave = pty.openpty()
    try:
        resize(slave, 28, 110)
        saved_mode = termios.tcgetattr(slave)
        with attach_ui(
            bun, bootstrap, stdin=slave, stdout=slave, stderr=slave,
            env={**os.environ, "TERM": "xterm-256color"},
        ) as ui:
            try:
                yield master, slave, ui
                deadline = time.monotonic() + TIMEOUT
                shutdown_output = bytearray()
                while ui.poll() is None and time.monotonic() < deadline:
                    if select.select([master], [], [], 0.05)[0]:
                        shutdown_output.extend(os.read(master, 65536))
                while select.select([master], [], [], 0)[0]:
                    shutdown_output.extend(os.read(master, 65536))
                assert ui.poll() == 0, "OpenTUI failed to exit before the deadline"
                assert termios.tcgetattr(slave) == saved_mode, "OpenTUI did not restore the tty mode"
                assert b"\x1b[?1049l" in shutdown_output, "OpenTUI did not leave the alternate screen"
                assert b"\x1b[?25h" in shutdown_output, "OpenTUI did not restore the cursor"
            finally:
                if ui.poll() is None:
                    ui.kill()
                    ui.wait()
    finally:
        os.close(master)
        os.close(slave)


def resize(slave, rows, columns):
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))


def display_contains(terminal_fd, text):
    expected = text.encode()
    end = time.monotonic() + TIMEOUT
    output = bytearray()
    while time.monotonic() < end:
        if not select.select([terminal_fd], [], [], 0.1)[0]:
            continue
        output.extend(os.read(terminal_fd, 65536))
        if expected in output:
            return
        if len(output) > 128 * 1024:
            del output[:-65536]
    raise AssertionError(f"The real terminal never drew {text!r}.")


def operation_in(bootstrap, scope, index, state):
    end = time.monotonic() + TIMEOUT
    while time.monotonic() < end:
        operations = control(bootstrap, "snapshot", scope=scope)["operations"]
        if len(operations) > index and operations[index]["state"] == state:
            return operations[index]
        time.sleep(0.025)
    raise AssertionError(f"Operation {index + 1} never reached {state!r}.")


def start_pending(terminal_fd, bootstrap, scope, index, draft):
    os.write(terminal_fd, draft.encode() + F2)
    operation = operation_in(bootstrap, scope, index, "awaiting_approval")
    display_contains(terminal_fd, "F3 Allow")
    return operation


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--bun", type=Path, required=True)
    options = parser.parse_args()

    with fixture_host(options.host.resolve()) as (host, record):
        bootstrap = json.loads(record)
        epoch = control(bootstrap, "negotiate")["epoch"]
        initial = control(bootstrap, "open_session", epoch=epoch, expected_revision="1")
        scope = {key: initial[key] for key in ("epoch", "session_id", "generation")}
        with terminal(options.bun.resolve(), record) as (tty, slave, ui):
            display_contains(tty, "F2 Run")
            resize(slave, 30, 96)
            ui.send_signal(signal.SIGWINCH)
            draft = "你好🌿\n第二行"
            os.write(tty, b"\x1b[200~" + draft.encode() + b"\x1b[201~")
            display_contains(tty, "第二行")
            assert not control(bootstrap, "snapshot", scope=scope)["operations"]
            os.write(tty, F2)
            operation = operation_in(bootstrap, scope, 0, "awaiting_approval")
            assert draft in operation["output"]
            display_contains(tty, "F3 Allow")
            os.write(tty, F3)
            completed = operation_in(bootstrap, scope, 0, "completed")
            assert completed["id"] == operation["id"] and completed["effects"] == 1
            artifact = control(bootstrap, "artifact", scope=scope, artifact_id=completed["artifact_id"])
            assert artifact["operation_id"] == operation["id"]
            display_contains(tty, "Effects: 1")

            start_pending(tty, bootstrap, scope, 1, "deny")
            os.write(tty, F4)
            assert operation_in(bootstrap, scope, 1, "denied")["effects"] == 0
            display_contains(tty, "Fixture settled.")

            start_pending(tty, bootstrap, scope, 2, "stop")
            os.write(tty, F5)
            assert operation_in(bootstrap, scope, 2, "cancelled")["effects"] == 0
            display_contains(tty, "Fixture cancelled.")

            pending = start_pending(tty, bootstrap, scope, 3, "detach")
            os.write(tty, F10)

        assert host.poll() is None, "The independently running Host stopped after detach."
        assert operation_in(bootstrap, scope, 3, "awaiting_approval")["id"] == pending["id"]

        with terminal(options.bun.resolve(), record) as (tty, _, ui):
            display_contains(tty, "F3 Allow")
            os.write(tty, F4)
            final = operation_in(bootstrap, scope, 3, "denied")
            assert final["id"] == pending["id"] and final["effects"] == 0
            ui.send_signal(signal.SIGTERM)

        assert host.poll() is None, "The Host stopped when OpenTUI received SIGTERM."
    print("PASS real Bun/OpenTUI PTY: Unicode multiline paste, resize, allow/receipt, deny, Stop, detach and reattach, tty restore")


if __name__ == "__main__":
    main()
