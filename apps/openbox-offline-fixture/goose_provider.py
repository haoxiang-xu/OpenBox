"""Loopback OpenAI-compatible fixture provider for the Goose dev experiment (#522 S2).

Not a model. It answers `POST /v1/chat/completions` (streamed as SSE chunks, or as one JSON
object when the request has `stream: false`) from a fixed script, and records every request
body it receives so tests can read what Goose actually sent (tools offered, `max_tokens`, the
tool results Goose fed back).

Script (one step per request, in order):
  {"tool": "<suffix>", "arguments": {...}}   -> a single tool call to the offered tool whose
                                                 name ends with <suffix>; argument values may
                                                 use "{last_result.<field>}" to copy a field
                                                 of the JSON in the last tool message
  {"calls": [{"tool": ..., "arguments": ...}, ...]} -> several tool calls in one response
  {"text": "..."}                             -> a final assistant message
  {"redirect": "<url>"}                       -> HTTP 307 to <url> (tests that Goose cannot follow it)

Usage as a library: `server = create(script)`; `server.serve_forever()` in a thread;
`server.requests` is the list of recorded bodies. Binds 127.0.0.1 only.
"""

from __future__ import annotations

import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any


def _last_tool_json(messages: list[dict]) -> dict:
    for m in reversed(messages):
        if m.get("role") == "tool":
            content = m.get("content")
            if isinstance(content, list):
                content = "".join(p.get("text", "") for p in content if isinstance(p, dict))
            try:
                v = json.loads(content)
                return v if isinstance(v, dict) else {}
            except (TypeError, ValueError):
                return {}
    return {}


def _fill(value: Any, last: dict) -> Any:
    if isinstance(value, str):
        return re.sub(r"\{last_result\.([A-Za-z0-9_]+)\}", lambda m: str(last.get(m.group(1), "")), value)
    if isinstance(value, dict):
        return {k: _fill(v, last) for k, v in value.items()}
    return value


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_: Any) -> None:
        pass

    def _json(self, code: int, body: dict) -> None:
        raw = json.dumps(body).encode()
        try:
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the client (Goose) went away, e.g. its process was refused or stopped

    def do_GET(self) -> None:  # model listing probes, recorded separately from chat requests
        with self.server.lock:
            self.server.gets.append(self.path)
        if self.path.rstrip("/").endswith("/models"):
            self._json(200, {"object": "list", "data": [{"id": self.server.model, "object": "model"}]})
        else:
            self._json(404, {"error": {"message": "not found"}})

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length) or b"{}")
        srv = self.server
        # Requests that offer no tools (Goose's session-title generation) get a short
        # text answer and do not consume a script step.
        scripted = bool(body.get("tools"))
        with srv.lock:
            srv.requests.append({"path": self.path, "scripted": scripted, "headers": {k.lower(): v for k, v in self.headers.items() if k.lower() != "authorization"}, "authorization_present": "authorization" in {k.lower() for k in self.headers}, "body": body})
            index = srv.step if scripted else -1
            if scripted:
                srv.step += 1
        if not self.path.rstrip("/").endswith("chat/completions"):
            self._json(404, {"error": {"message": f"unexpected path {self.path}"}})
            return
        if srv.delay:
            time.sleep(srv.delay)
        if 0 <= index < len(srv.script) and "redirect" in srv.script[index]:
            self.send_response(307)
            self.send_header("Location", srv.script[index]["redirect"])
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if index < 0:
            step = {"text": "Fixture title"}
        elif index >= len(srv.script):
            step = {"text": "fixture script exhausted"}
        else:
            step = srv.script[index]
        tools = [t.get("function", {}).get("name", "") for t in body.get("tools") or []]
        message: dict[str, Any]
        finish = "stop"
        wanted = step.get("calls") or ([step] if "tool" in step else [])
        if wanted:
            calls = []
            last = _last_tool_json(body.get("messages") or [])
            for n, want in enumerate(wanted):
                matches = [t for t in tools if t == want["tool"] or t.endswith("__" + want["tool"])]
                if len(matches) != 1:
                    step = {"text": f"fixture: tool {want['tool']} not offered exactly once; offered {tools}"}
                    break
                args = _fill(want.get("arguments", {}), last)
                calls.append({"id": f"call_fixture_{index}_{n}", "type": "function", "function": {"name": matches[0], "arguments": json.dumps(args)}})
            else:
                message = {"role": "assistant", "content": None, "tool_calls": calls}
                finish = "tool_calls"
        if "text" in step:
            message = {"role": "assistant", "content": step["text"]}
            finish = "stop"
        created = int(time.time())
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        if not body.get("stream"):
            self._json(200, {"id": f"chatcmpl-fixture-{index}", "object": "chat.completion", "created": created, "model": srv.model, "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage})
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()

        def chunk(delta: dict, finish_reason: Any = None, with_usage: bool = False) -> None:
            c = {"id": f"chatcmpl-fixture-{index}", "object": "chat.completion.chunk", "created": created, "model": srv.model, "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]}
            if with_usage:
                c["usage"] = usage
            self.wfile.write(b"data: " + json.dumps(c).encode() + b"\n\n")
            self.wfile.flush()

        if "tool_calls" in message:
            for n, call in enumerate(message["tool_calls"]):
                chunk({"role": "assistant", "content": None, "tool_calls": [{"index": n, "id": call["id"], "type": "function", "function": {"name": call["function"]["name"], "arguments": ""}}]})
                chunk({"tool_calls": [{"index": n, "function": {"arguments": call["function"]["arguments"]}}]})
        else:
            chunk({"role": "assistant", "content": message["content"]})
        chunk({}, finish, with_usage=True)
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()
        self.close_connection = True


def create(script: list[dict], model: str = "gpt-4o", delay: float = 0.0) -> ThreadingHTTPServer:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    server.daemon_threads = True
    server.script = script
    server.model = model
    server.delay = delay
    server.requests = []
    server.gets = []
    server.step = 0
    server.lock = threading.Lock()
    return server
