"""Drive the actual Bun/OpenTUI and Rust process pair through a PTY."""
import argparse
from contextlib import closing, contextmanager
import fcntl
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import secrets
import select
import signal
import struct
import subprocess
import termios
import threading
import time

import pyte

APP = Path(__file__).resolve().parents[1]
F2 = b"\x1bOQ"
F3 = b"\x1bOR"
F4 = b"\x1bOS"
F5 = b"\x1b[15~"
F10 = b"\x1b[21~"


class Terminal:
    def __init__(self, fd):
        self.fd = fd
        self.transcript = bytearray()
        self.screen = pyte.Screen(120, 24)
        self.stream = pyte.ByteStream(self.screen)

    @property
    def display(self):
        return "\n".join(line.rstrip() for line in self.screen.display)

    def read(self, timeout):
        if select.select([self.fd], [], [], timeout)[0]:
            data = os.read(self.fd, 65536)
            self.transcript.extend(data)
            self.stream.feed(data)
            return True
        return False

    def wait(self, text, timeout=10):
        deadline = time.monotonic() + timeout
        while text not in self.display:
            if time.monotonic() >= deadline:
                raise AssertionError(f"Terminal did not draw {text!r}:\n{self.display}")
            self.read(0.05)

    def key(self, data):
        os.write(self.fd, data)


# Declared context window (Ollama num_ctx) for every Host launched here.
WINDOW = "8192"


@contextmanager
def terminal(args, case, endpoint, model):
    master, slave = pty.openpty()
    tty = Terminal(master)
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
        original = termios.tcgetattr(slave)
        with subprocess.Popen(
            [args.bun, "--no-env-file", "src/main.jsx", str(args.host), endpoint, model, WINDOW],
            cwd=APP, stdin=slave, stdout=slave, stderr=slave, start_new_session=True,
            env={**os.environ, "TERM": "xterm-256color"},
        ) as ui:
            try:
                tty.wait("F2 Run", timeout=15)
                backend = int(subprocess.check_output(["pgrep", "-P", str(ui.pid)]).strip())
                yield tty
                tty.key(F10)
                deadline = time.monotonic() + 8
                while ui.poll() is None and time.monotonic() < deadline:
                    tty.read(0.05)
                while tty.read(0):
                    pass
                assert ui.poll() == 0, "OpenTUI did not exit cleanly"
                assert termios.tcgetattr(slave) == original, "TTY mode was not restored"
                assert b"\x1b[?1049l" in tty.transcript and b"\x1b[?25h" in tty.transcript
                try:
                    os.kill(backend, 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AssertionError("The Rust child survived closing its terminal")
            finally:
                if ui.poll() is None:
                    os.killpg(ui.pid, signal.SIGKILL)
                    ui.wait(timeout=5)
    finally:
        os.close(master)
        os.close(slave)
        if args.evidence:
            (args.evidence / f"{case}.pty").write_bytes(tty.transcript)


@contextmanager
def ollama_fixture(text, case):
    requests = []
    errors = []
    entered = threading.Event()
    release = threading.Event()
    digest = hashlib.sha256(text.encode()).hexdigest()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            if self.path == "/api/show":
                # The Host refuses to start unless num_ctx equals the declared window.
                content = json.dumps({
                    "parameters": f"num_ctx                        {WINDOW}",
                    "model_info": {"qwen3.context_length": 40960},
                }).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(content)))
                self.end_headers()
                self.wfile.write(content)
                return
            try:
                assert self.path == "/api/chat"
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append(request)
                assert request["model"] == "fixture:local" and request["stream"] is False
                body = {
                    "model": "fixture:local", "done": True, "done_reason": "stop",
                    "prompt_eval_count": 20, "eval_count": 8,
                }
                call = {"function": {"name": "sha256_text", "arguments": {"text": text}}}
                if len(requests) == 1:
                    entered.set()
                    assert len(request["messages"]) == 1
                    assert text in request["messages"][0]["content"]
                    assert request["tools"][0]["function"]["name"] == "sha256_text"
                    if case == "inflight":
                        release.wait(timeout=12)
                    body["message"] = {
                        "role": "assistant", "content": "",
                        "tool_calls": [{"id": "fixture-call", **call}],
                    }
                else:
                    assert case in {"allow", "oversized"} and len(requests) == 2, "Unexpected model round"
                    assert request["messages"] == [
                        requests[0]["messages"][0],
                        {"role": "assistant", "tool_calls": [call]},
                        {"role": "tool", "content": digest},
                    ]
                    body["message"] = {
                        "role": "assistant",
                        "content": "x" * 1_100_000 if case == "oversized" else f"BOX-{digest}",
                    }
                content = json.dumps(body).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(content)))
                self.end_headers()
                self.wfile.write(content)
            except (BrokenPipeError, ConnectionResetError):
                if case != "inflight":
                    raise
            except Exception as error:
                errors.append(repr(error))
                self.send_error(500)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"127.0.0.1:{server.server_port}", requests, entered
    finally:
        release.set()
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)
        assert not errors, errors


def prompt_for(text):
    return (
        f'Call sha256_text exactly once with this exact text: "{text}". '
        "After receiving the tool result, issue a receipt by copying the entire digest exactly "
        "as returned. Output BOX- followed immediately by the complete digest. Output only that "
        "receipt, with no Markdown."
    )


def wire_contract(args):
    text = "OpenBox-wire"
    digest = hashlib.sha256(text.encode()).hexdigest()
    with ollama_fixture(text, "allow") as (provider, requests, _):
        with subprocess.Popen(
            [args.host, provider, "fixture:local", WINDOW],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        ) as host:
            try:
                assert select.select([host.stdout], [], [], 5)[0], "Host did not bootstrap"
                bootstrap = json.loads(host.stdout.readline())
                assert set(bootstrap) == {"version", "endpoint", "token", "run_id"}
                assert bootstrap["version"] == 1
                authority = bootstrap["endpoint"].removeprefix("http://")
                auth = {"Authorization": f"Bearer {bootstrap['token']}"}
                run_id = bootstrap["run_id"]

                def send(command, status, headers=auth, path="/v1/control"):
                    with closing(HTTPConnection(authority, timeout=5)) as conn:
                        conn.request("POST", path, json.dumps(command), {
                            **headers, "Content-Type": "application/json",
                        })
                        response = conn.getresponse()
                        response.read()
                        assert response.status == status, (response.status, status)

                start = {"type": "start", "run_id": run_id, "prompt": prompt_for(text)}
                send(start, 403, headers={})
                send(start, 403, headers={**auth, "Origin": "http://localhost"})
                send(start, 404, path="/v2/control")
                send({**start, "unexpected": True}, 422)
                send({**start, "run_id": "00000000-0000-0000-0000-000000000000"}, 404)
                assert len(requests) == 0

                with closing(HTTPConnection(authority, timeout=5)) as conn:
                    conn.request("GET", "/v1/events", headers=auth)
                    stream = conn.getresponse()
                    assert stream.status == 200

                    def snapshot(phase):
                        for line in stream:
                            if not line.startswith(b"data: "):
                                continue
                            view = json.loads(line[6:])
                            assert set(view) == {"run_id", "revision", "model", "phase", "approval", "result"}
                            assert view["run_id"] == run_id
                            if view["phase"] == phase:
                                return view
                        raise AssertionError(f"Rust Host did not publish {phase}")

                    snapshot("idle")
                    send(start, 202)
                    approval = snapshot("awaiting_approval")["approval"]
                    assert approval["text"] == text and approval["call_id"] == "fixture-call"
                    respond = {"type": "respond", "run_id": run_id, "decision": "allow"}
                    send({**respond, "approval_id": "00000000-0000-0000-0000-000000000000"}, 409)
                    assert len(requests) == 1
                    respond["approval_id"] = approval["id"]
                    send(respond, 202)
                    send(respond, 409)
                    final = snapshot("completed")["result"]
                    assert final["receipt"] == {"call_id": approval["call_id"], "digest": digest}
                    assert final["answer"] == f"BOX-{digest}" and final["model_requests"] == 2
            finally:
                host.stdin.close()
                try:
                    host.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    host.kill()
                    host.wait()
                    raise
        assert host.returncode == 0 and len(requests) == 2
    print("wire: bearer, Origin, version, schema, run identity and stale approval verified")


def offline(args):
    text = "OpenBox-终端"
    digest = hashlib.sha256(text.encode()).hexdigest()
    for case, key, state in (
        ("allow", F3, "Completed"),
        ("deny", F4, "Denied"),
        ("pending", F5, "Cancelled"),
        ("inflight", F5, "Cancelled"),
    ):
        with ollama_fixture(text, case) as (endpoint, requests, entered):
            with terminal(args, case, endpoint, "fixture:local") as tty:
                tty.key(prompt_for(text).encode() + F2)
                assert entered.wait(8), "Rust did not reach the Ollama fixture"
                if case != "inflight":
                    tty.wait("Awaiting approval")
                    tty.wait(f"Tool text: {text}")
                else:
                    tty.wait("Waiting for model")
                assert len(requests) == 1, "The model resumed before approval"
                tty.key(key)
                tty.wait(state)
                if case == "allow":
                    tty.wait(f"BOX-{digest}")
                    tty.wait("fixture-call")
                else:
                    assert "SHA-256 receipt:" not in tty.display
                expected_requests = 2 if case == "allow" else 1
                tty.wait(f"Model requests: {expected_requests}")
                assert len(requests) == expected_requests
                if args.evidence:
                    (args.evidence / f"{case}.screen.txt").write_text(tty.display + "\n")
        print(f"{case}: {state}; requests={len(requests)}; TTY restored, child reaped")


def long_approval(args):
    text = "x" * 3000 + "UNIQUE-END"
    digest = hashlib.sha256(text.encode()).hexdigest()
    with ollama_fixture(text, "allow") as (endpoint, requests, entered):
        with terminal(args, "long-approval", endpoint, "fixture:local") as tty:
            tty.key(prompt_for(text).encode() + F2)
            assert entered.wait(8), "Rust did not reach the Ollama fixture"
            tty.wait("Awaiting approval")
            tty.wait("PgUp/PgDn View")
            assert "UNIQUE-END" not in tty.display, "Long input unexpectedly fits on one screen"
            tty.key(b"\x1b[6~" * 3)
            tty.wait("UNIQUE-END")
            tty.key(b"\x1b[5~" * 3)
            tty.wait("Awaiting approval")
            tty.key(F3)
            tty.wait("Completed")
            tty.wait(f"BOX-{digest}")
            tty.wait("Model requests: 2")
            assert len(requests) == 2
    print("long approval: PageDown reveals complete arguments; PageUp restores heading; approval completes")


def oversized_output(args):
    text = "OpenBox-oversized-response"
    digest = hashlib.sha256(text.encode()).hexdigest()
    with ollama_fixture(text, "oversized") as (endpoint, requests, entered):
        with terminal(args, "oversized", endpoint, "fixture:local") as tty:
            tty.key(prompt_for(text).encode() + F2)
            assert entered.wait(8), "Rust did not reach the Ollama fixture"
            tty.wait("Awaiting approval")
            tty.key(F3)
            tty.wait("Failed")
            tty.wait("Ollama response exceeds the byte limit")
            tty.wait(f"SHA-256 receipt: {digest}")
            tty.wait("Model requests: 2")
            assert "Lost connection" not in tty.display
            assert len(requests) == 2
    print("oversized output: bounded Failed snapshot retains the Tool receipt and connection")


def live(args):
    text = f"OpenBox-TUI-{secrets.token_hex(8)}"
    digest = hashlib.sha256(text.encode()).hexdigest()
    with terminal(args, "qwen3", "127.0.0.1:11434", "qwen3:14b") as tty:
        tty.key(prompt_for(text).encode() + F2)
        tty.wait("Awaiting approval", timeout=90)
        tty.wait(f"Tool text: {text}")
        tty.key(F3)
        tty.wait("Completed", timeout=90)
        tty.wait(f"BOX-{digest}")
        tty.wait("Model requests: 2")
        if args.evidence:
            (args.evidence / "qwen3.screen.txt").write_text(tty.display + "\n")
    print(f"qwen3:14b: text={text}; verified=BOX-{digest}; requests=2; TTY restored, child reaped")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bun", type=str, default="bun")
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--real", action="store_true")
    args = parser.parse_args()
    args.host = args.host.resolve()
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
    if args.real:
        live(args)
    else:
        offline(args)
        wire_contract(args)
        long_approval(args)
        oversized_output(args)


if __name__ == "__main__":
    main()
