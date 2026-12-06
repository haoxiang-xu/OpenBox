"""CI tests for the Python worker's protocol layer (stdlib only, no Unchain).

Label: fake-protocol for the tools (scripted stand-ins); the protocol loop,
stdin watcher and EOF shutdown are the real openbox_py_worker code.
Run: python3 -B -m unittest discover -s workers/python/tests
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
PKG = HERE.parent

RUNNER = textwrap.dedent(
    """
    import subprocess, sys, time
    from openbox_py_worker.protocol import Tool, Worker
    def echo(args, ctx):
        return args
    def block(args, ctx):
        c = subprocess.Popen(["/bin/sleep", "600"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        open(args["pid_file"], "w").write(f"{c.pid}\\n")
        c.wait()
        return {}
    schema = {"type": "object", "additionalProperties": False, "properties": {"x": {"type": "integer"}, "pid_file": {"type": "string"}}}
    Worker("env.test", [Tool("echo", "echo", schema, {}, "read", [], echo),
                        Tool("block", "block", schema, {}, "exec", [], block)]).serve()
    """
)


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


class ProtocolTest(unittest.TestCase):
    def start(self) -> subprocess.Popen:
        env = {"PATH": "/usr/bin:/bin", "PYTHONPATH": str(PKG), "PYTHONDONTWRITEBYTECODE": "1"}
        p = subprocess.Popen(
            [sys.executable, "-c", RUNNER],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=env,
            text=True,
            process_group=0,
        )
        self.addCleanup(lambda: (p.poll() is None) and os.killpg(p.pid, signal.SIGKILL))
        return p

    def send(self, p, **m):
        p.stdin.write(json.dumps({"schema": "openbox.worker.v1", **m}) + "\n")
        p.stdin.flush()

    def recv(self, p):
        return json.loads(p.stdout.readline())

    def invoke(self, p, iid, tool, args):
        self.send(p, type="invoke", invocation_id=iid, caller={"kind": "direct", "id": "t"}, binding_rev="b",
                  env_rev="sha256:" + "0" * 64, policy_rev="p", approval_ref=None, tool=tool, arguments=args,
                  artifact_refs=[], deadline_ms=1000)

    def test_describe_invoke_duplicate_unknown_and_invalid(self):
        p = self.start()
        self.send(p, type="describe")
        d = self.recv(p)
        self.assertEqual(d["type"], "describe_result")
        self.assertEqual([t["name"] for t in d["tools"]], ["echo", "block"])
        self.invoke(p, "i1", "echo", {"x": 1})
        o = self.recv(p)
        self.assertEqual((o["status"], o["result"]), ("completed", {"x": 1}))
        self.assertRegex(o["result_sha256"], "^[0-9a-f]{64}$")
        self.invoke(p, "i1", "echo", {"x": 1})
        o = self.recv(p)
        self.assertEqual((o["status"], o["error"]["code"]), ("failed", "invalid_arguments"))
        self.invoke(p, "i2", "nope", {})
        self.assertEqual(self.recv(p)["error"]["code"], "unavailable")
        self.invoke(p, "i3", "echo", {"x": "not an int"})
        self.assertEqual(self.recv(p)["error"]["code"], "invalid_arguments")
        self.invoke(p, "i4", "echo", {"y": 1})
        self.assertEqual(self.recv(p)["error"]["code"], "invalid_arguments")

    def test_stdin_eof_while_blocked_kills_tool_child_and_exits(self):
        p = self.start()
        with tempfile.TemporaryDirectory() as tmp:
            pid_file = Path(tmp) / "pid"
            self.invoke(p, "b1", "block", {"pid_file": str(pid_file)})
            deadline = time.monotonic() + 10
            while not (pid_file.exists() and pid_file.read_text().strip()) and time.monotonic() < deadline:
                time.sleep(0.02)
            child = int(pid_file.read_text())
            p.stdin.close()
            p.wait(timeout=5)
            deadline = time.monotonic() + 5
            while alive(child) and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertFalse(alive(child), "tool child survived worker EOF")


if __name__ == "__main__":
    unittest.main()
