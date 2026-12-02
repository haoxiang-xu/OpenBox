"""Exercise C1 history, terminal projections, and Host failure in a real PTY."""

import argparse
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import signal
import subprocess
import sys
import tempfile
import termios
import time
import uuid

from pty_smoke import (
    F2,
    F3,
    F4,
    F10,
    TIMEOUT,
    control,
    display_contains,
    fixture_host,
    operation_in,
    resize,
    terminal,
)


PAGE_UP = b"\x1b[5~"
PAGE_DOWN = b"\x1b[6~"
HISTORY_MARKER = re.compile(rb"C1-HISTORY-\d\d")


def open_session(record):
    bootstrap = json.loads(record)
    epoch = control(bootstrap, "negotiate")["epoch"]
    session = control(bootstrap, "open_session", epoch=epoch, expected_revision="1")
    scope = {key: session[key] for key in ("epoch", "session_id", "generation")}
    return bootstrap, scope


def submit_from_host(bootstrap, scope, text):
    control(
        bootstrap, "submit", scope=scope, operation_key=str(uuid.uuid4()),
        expected_revision="1", text=text, scenario="single",
    )


def read_render(tty, predicate, description):
    """Return the terminal bytes emitted through the first matching render."""
    output = bytearray()
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if select.select([tty], [], [], 0.1)[0]:
            output.extend(os.read(tty, 65536))
            if predicate(output):
                return bytes(output)
            if len(output) > 128 * 1024:
                del output[:-65536]
    raise AssertionError(f"The real terminal never drew {description}.")


def history_and_focus(host_path, bun):
    with fixture_host(host_path) as (_, record):
        bootstrap, scope = open_session(record)
        for number in range(10):
            lines = "\n".join(f"Transcript {number:02d} line {line:02d}" for line in range(8))
            submit_from_host(bootstrap, scope, f"C1-HISTORY-{number:02d}\n{lines}")
            operation = operation_in(bootstrap, scope, number, "awaiting_approval")
            approval = operation["approvals"][0]
            control(
                bootstrap, "respond", scope=scope, operation_id=operation["id"],
                approval_id=approval["id"], intent_revision=approval["intent_revision"],
                decision="deny",
            )
            operation_in(bootstrap, scope, number, "denied")

        with terminal(bun, record) as (tty, _, _):
            initial = read_render(
                tty, lambda output: b"C1-HISTORY-09" in output,
                "the initial tail",
            )
            at_tail = set(HISTORY_MARKER.findall(initial))
            os.write(tty, b"draft-before|")
            display_contains(tty, "draft-before|")
            os.write(tty, PAGE_UP)
            read_render(
                tty, lambda output: bool(set(HISTORY_MARKER.findall(output)) - at_tail),
                "older operations after Page Up",
            )

            # The new approval appears in the fixed controls outside the transcript.
            # Seeing that update establishes that the UI received this operation.
            submit_from_host(bootstrap, scope, "C1-FRESH-TAIL")
            operation_in(bootstrap, scope, 10, "awaiting_approval")
            updated = read_render(tty, lambda output: b"F3 Allow" in output, "the new approval")
            assert b"C1-FRESH-TAIL" not in updated, "Incoming output pulled the viewport to the tail"

            os.write(tty, PAGE_DOWN + PAGE_DOWN)
            display_contains(tty, "C1-FRESH-TAIL")
            os.write(tty, F4)
            operation_in(bootstrap, scope, 10, "denied")
            display_contains(tty, "Fixture settled.")

            suffix = "x" * 160 + "草稿🌿"
            os.write(tty, b"\x1b[200~" + suffix.encode() + b"\x1b[201~")
            display_contains(tty, "草稿🌿")
            assert len(control(bootstrap, "snapshot", scope=scope)["operations"]) == 11
            os.write(tty, F2)
            draft = operation_in(bootstrap, scope, 11, "awaiting_approval")
            assert f"Received: draft-before|{suffix}\n" in draft["output"]
            os.write(tty, F10)
    print("PASS T06 real PTY: retained history during new output, focus, and an intact long draft")


def sanitized_output(host_path, bun):
    with fixture_host(host_path) as (_, record):
        bootstrap, scope = open_session(record)
        with terminal(bun, record) as (tty, _, _):
            display_contains(tty, "F2 Run")
            title_control = "\x1b]2;C1_UNTRUSTED_TITLE\x07"
            raw = f"C1_LEFT_{title_control}\x9dC1_RIGHT"
            submit_from_host(bootstrap, scope, raw)
            operation = operation_in(bootstrap, scope, 0, "awaiting_approval")
            assert operation["output"].startswith(f"Received: {raw}\n"), "Host output lost raw evidence"

            rendered = read_render(
                tty, lambda output: b"C1_LEFT_" in output and b"C1_RIGHT" in output,
                "both printable sides of the Host output",
            )
            assert title_control.encode() not in rendered, "UI emitted the untrusted OSC title command"
            assert b"\x1b]2;C1_UNTRUSTED_TITLE" not in rendered, "UI emitted an incomplete OSC command"
            assert "\x9d".encode() not in rendered, "UI emitted an untrusted C1 control character"
            os.write(tty, F10)
    print("PASS T07 real PTY: display strips controls while Host retains original bytes")


def host_exit_while_waiting(host_path, bun):
    with fixture_host(host_path) as (host, record):
        bootstrap, scope = open_session(record)
        with terminal(bun, record) as (tty, _, _):
            display_contains(tty, "F2 Run")
            submit_from_host(bootstrap, scope, "C1-EXIT-WAITING")
            waiting = operation_in(bootstrap, scope, 0, "awaiting_approval")
            assert waiting["effects"] == 0
            display_contains(tty, "F3 Allow")

            host.terminate()
            host.wait(timeout=TIMEOUT)
            detached = read_render(
                tty, lambda output: b"Detached" in output and b"TransportLost" in output,
                "an explicit disconnected state after Host exit",
            )
            assert b"Fixture settled." not in detached
            assert b"Fixture cancelled." not in detached
            os.write(tty, F10)
    print("PASS T08 real PTY: Host exit during approval, explicit loss, and TUI terminal restore")


def binding_switch_keeps_open_terminal_pinned(host_path, bun):
    with fixture_host(host_path) as (_, record):
        bootstrap, old_scope = open_session(record)
        before = control(bootstrap, "negotiate")["binding"]
        assert before["bundle_id"] == "c1-fixture-v1"
        with terminal(bun, record) as (old_tty, _, _):
            read_render(
                old_tty, lambda output: b"c1-fixture-v1" in output and b"F2 Run" in output,
                "the A binding and its input controls",
            )
            os.write(old_tty, b"C1-OLD-SESSION")
            display_contains(old_tty, "C1-OLD-SESSION")
            os.write(old_tty, F2)
            old = operation_in(bootstrap, old_scope, 0, "awaiting_approval")
            assert old["bundle_id"] == before["bundle_id"]
            display_contains(old_tty, "F3 Allow")

            selected = control(
                bootstrap, "select_fixture_binding", epoch=old_scope["epoch"],
                expected_revision=before["revision"], bundle_id="c1-fixture-v2",
            )
            assert selected["bundle_id"] == "c1-fixture-v2"
            fresh = control(
                bootstrap, "open_session", epoch=old_scope["epoch"],
                expected_revision=selected["revision"],
            )
            new_scope = {key: fresh[key] for key in ("epoch", "session_id", "generation")}
            assert new_scope != old_scope
            assert not fresh["operations"]

            with terminal(bun, record) as (new_tty, _, _):
                read_render(
                    new_tty, lambda output: b"c1-fixture-v2" in output and b"F2 Run" in output,
                    "the B binding and its input controls",
                )
                os.write(new_tty, b"C1-NEW-SESSION")
                display_contains(new_tty, "C1-NEW-SESSION")
                os.write(new_tty, F2)
                new = operation_in(bootstrap, new_scope, 0, "awaiting_approval")
                assert new["bundle_id"] == selected["bundle_id"] and new["id"] != old["id"]
                read_render(
                    new_tty, lambda output: b"Received: C1-NEW-SESSION" in output and b"F3 Allow" in output,
                    "B output and its approval",
                )

                # The already attached TUI should answer its original approval.
                os.write(old_tty, F3)
                display_contains(old_tty, "Effects: 1")
                completed = operation_in(bootstrap, old_scope, 0, "completed")
                assert completed["id"] == old["id"]
                assert completed["bundle_id"] == before["bundle_id"]
                assert completed["effects"] == 1
                artifact = control(bootstrap, "artifact", scope=old_scope, artifact_id=completed["artifact_id"])
                assert artifact["operation_id"] == old["id"]
                assert control(bootstrap, "snapshot", scope=new_scope)["operations"] == [new]

                os.write(new_tty, F4)
                display_contains(new_tty, "Fixture settled.")
                denied = operation_in(bootstrap, new_scope, 0, "denied")
                assert denied["id"] == new["id"] and denied["effects"] == 0
                os.write(new_tty, F10)
            os.write(old_tty, F10)
    print("PASS real PTY A/B binding: old approval and receipt stay on A while new UI runs B")


def launcher_keeps_host_diagnostics_out_of_terminal(host_path, bun):
    marker = "OPENBOX_C1_HOST_STDERR_SENTINEL"
    launcher_path = Path(__file__).resolve().parents[1] / "launcher.py"
    with tempfile.TemporaryDirectory(prefix="openbox-launcher-test-") as directory:
        wrapper = Path(directory) / "host-with-stderr"
        wrapper.write_text(f"#!/bin/sh\nprintf '%s\\n' {marker} >&2\nexec {shlex.quote(str(host_path))}\n")
        wrapper.chmod(0o700)
        master, slave = pty.openpty()
        try:
            resize(slave, 28, 110)
            saved_mode = termios.tcgetattr(slave)
            with subprocess.Popen(
                [sys.executable, str(launcher_path), "--host", str(wrapper), "--bun", str(bun)],
                stdin=slave, stdout=slave, stderr=slave, start_new_session=True,
                env={**os.environ, "TERM": "xterm-256color"},
            ) as launcher:
                try:
                    startup = read_render(master, lambda output: b"F2 Run" in output, "the launcher's TUI")
                    os.write(master, F10)
                    detached = read_render(master, lambda output: b"Host is running." in output, "the reattach prompt")
                    os.write(master, b"q\n")
                    assert launcher.wait(timeout=TIMEOUT) == 0
                    assert termios.tcgetattr(slave) == saved_mode, "Launcher did not restore the tty mode"
                    assert marker.encode() not in startup + detached, "Raw Host stderr reached the terminal"
                finally:
                    if launcher.poll() is None:
                        os.killpg(launcher.pid, signal.SIGKILL)
                        launcher.wait()
        finally:
            os.close(master)
            os.close(slave)
    print("PASS T07 real launcher PTY: Host stderr stays outside the terminal stream")


def markdown_formatting(host_path, bun):
    with fixture_host(host_path) as (_, record):
        bootstrap, scope = open_session(record)
        with terminal(bun, record) as (tty, _, _):
            display_contains(tty, "F2 Run")
            submit_from_host(bootstrap, scope, "**C1-BOLD-MARKER**")
            operation = operation_in(bootstrap, scope, 0, "awaiting_approval")
            assert "**C1-BOLD-MARKER**" in operation["output"]
            rendered = read_render(tty, lambda output: b"C1-BOLD-MARKER" in output, "formatted Markdown")
            assert b"**C1-BOLD-MARKER**" not in rendered, "Markdown markers were not concealed"
            os.write(tty, F10)
    print("PASS T01 real PTY: Markdown formatting retains raw Host output")


def renderer_exception_restores_terminal(host_path, bun):
    with tempfile.TemporaryDirectory(prefix="openbox-render-fault-") as directory:
        preload = Path(directory) / "fault.js"
        preload.write_text('''import { CliRenderer } from "@opentui/core";
const original = CliRenderer.prototype.requestRender;
CliRenderer.prototype.requestRender = function (...args) {
  if (!this.__faultInstalled) {
    this.__faultInstalled = true;
    this.addPostProcessFn(() => {
      process.stderr.write("C1_RENDER_FAULT_INJECTED");
      throw new Error("C1_RENDER_FAULT");
    });
  }
  return original.apply(this, args);
};
''')
        # Resolve the installed package from the app, without changing production code.
        preload.write_text(preload.read_text().replace('"@opentui/core"', json.dumps(str(Path(__file__).resolve().parents[1] / "node_modules/@opentui/core/index.bun.js"))))
        wrapper = Path(directory) / "bun-with-fault"
        wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(str(bun))} --preload {shlex.quote(str(preload))} \"$@\"\n")
        wrapper.chmod(0o700)
        with fixture_host(host_path) as (_, record):
            master, slave = pty.openpty()
            try:
                resize(slave, 28, 110)
                saved = termios.tcgetattr(slave)
                from pty_smoke import attach_ui
                with attach_ui(str(wrapper), record, stdin=slave, stdout=slave, stderr=slave,
                               env={**os.environ, "TERM": "xterm-256color"}) as ui:
                    output = bytearray()
                    deadline = time.monotonic() + TIMEOUT
                    while ui.poll() is None and time.monotonic() < deadline:
                        if select.select([master], [], [], 0.05)[0]:
                            output.extend(os.read(master, 65536))
                    while select.select([master], [], [], 0)[0]:
                        output.extend(os.read(master, 65536))
                    if ui.poll() is None:
                        ui.kill()
                        ui.wait()
                        raise AssertionError("Renderer exception did not exit")
                    assert ui.returncode != 0, "Renderer failure was reported as success"
                    assert b"C1_RENDER_FAULT_INJECTED" in output, "Frame fault was not injected"
                    assert termios.tcgetattr(slave) == saved, "Renderer failure left terminal mode changed"
                    assert b"\x1b[?1049l" in output and b"\x1b[?25h" in output
            finally:
                os.close(master)
                os.close(slave)
    print("PASS T08 real PTY: renderer frame exception restores terminal and fails")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--bun", type=Path, required=True)
    options = parser.parse_args()
    host_path, bun = options.host.resolve(), options.bun.resolve()
    history_and_focus(host_path, bun)
    sanitized_output(host_path, bun)
    host_exit_while_waiting(host_path, bun)
    binding_switch_keeps_open_terminal_pinned(host_path, bun)
    launcher_keeps_host_diagnostics_out_of_terminal(host_path, bun)
    markdown_formatting(host_path, bun)
    renderer_exception_restores_terminal(host_path, bun)


if __name__ == "__main__":
    main()
