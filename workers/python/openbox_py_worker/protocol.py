"""openbox.worker.v1 JSON-lines loop (goose-architecture.md section 7.3).

Threads:
- the stdin watcher (main thread) only reads protocol lines; it never runs a tool,
  so it sees EOF even while a tool is blocked;
- one executor thread runs tools in arrival order.

On stdin EOF the worker kills its own process group (itself and every tool
child, which stay in that group) without waiting for the running tool.
"""

from __future__ import annotations

import hashlib
import json
import os
import queue
import signal
import sys
import threading
from typing import Any, Callable

SCHEMA = "openbox.worker.v1"
ERROR_CODES = {
    "invalid_arguments",
    "denied",
    "unavailable",
    "timeout",
    "cancelled",
    "host_service_failed",
    "internal",
}


def canonical(value: Any) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class ToolError(Exception):
    def __init__(self, code: str, message: str) -> None:
        if code not in ERROR_CODES:
            code = "internal"
        super().__init__(message)
        self.code = code
        self.message = message


class Tool:
    def __init__(
        self,
        name: str,
        description: str,
        input_schema: dict[str, Any],
        result_schema: dict[str, Any],
        effect_class: str,
        host_services: list[str],
        run: Callable[[dict[str, Any], "InvokeContext"], Any],
    ) -> None:
        self.name = name
        self.description = description
        self.input_schema = input_schema
        self.result_schema = result_schema
        self.effect_class = effect_class
        self.host_services = host_services
        self.run = run

    def descriptor(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "description": self.description,
            "input_schema": self.input_schema,
            "result_schema": self.result_schema,
            "effect_class": self.effect_class,
            "host_services": self.host_services,
        }


class InvokeContext:
    def __init__(self, message: dict[str, Any], worker: "Worker") -> None:
        self.invocation_id: str = message["invocation_id"]
        self.caller: dict[str, Any] = message["caller"]
        self.binding_rev: str = message["binding_rev"]
        self.worker = worker


def check_arguments(schema: dict[str, Any], args: Any) -> None:
    """Minimal closed-object check for the flat schemas the tools declare."""
    if not isinstance(args, dict):
        raise ToolError("invalid_arguments", "arguments must be an object")
    props = schema.get("properties", {})
    for key in schema.get("required", []):
        if key not in args:
            raise ToolError("invalid_arguments", f"missing argument: {key}")
    for key, value in args.items():
        if key not in props:
            raise ToolError("invalid_arguments", f"unknown argument: {key}")
        kind = props[key].get("type")
        if kind == "string" and not isinstance(value, str):
            raise ToolError("invalid_arguments", f"{key} must be a string")
        if kind == "integer" and (isinstance(value, bool) or not isinstance(value, int)):
            raise ToolError("invalid_arguments", f"{key} must be an integer")
        minimum = props[key].get("minimum")
        if kind == "integer" and minimum is not None and value < minimum:
            raise ToolError("invalid_arguments", f"{key} must be >= {minimum}")


class Worker:
    def __init__(self, environment_id: str, tools: list[Tool]) -> None:
        self.environment_id = environment_id
        self.tools = {t.name: t for t in tools}
        self.out_lock = threading.Lock()
        self.jobs: "queue.Queue[dict[str, Any] | None]" = queue.Queue()
        self.state_lock = threading.Lock()
        # invocation_id -> "queued" | "running" | "completed" | "failed" | "cancelled"
        self.states: dict[str, str] = {}
        self.cancel_requested: set[str] = set()

    def send(self, message: dict[str, Any]) -> None:
        line = json.dumps({"schema": SCHEMA, **message}, ensure_ascii=False, separators=(",", ":"))
        with self.out_lock:
            sys.stdout.write(line + "\n")
            sys.stdout.flush()

    def describe(self) -> None:
        modules = []
        for name in sorted(sys.modules):
            if name == "openbox_py_worker" or name.startswith(("openbox_py_worker.", "unchain")):
                module = sys.modules[name]
                modules.append({"name": name, "file": getattr(module, "__file__", None)})
        self.send(
            {
                "type": "describe_result",
                "environment_id": self.environment_id,
                "tools": [t.descriptor() for t in self.tools.values()],
                "process": {
                    "pid": os.getpid(),
                    "executable": os.path.realpath(sys.executable),
                    "sys_path": list(sys.path),
                    "modules": modules,
                },
            }
        )

    def outcome(self, invocation_id: str, status: str, result: Any = None, error: ToolError | None = None) -> None:
        payload: dict[str, Any] = {
            "type": "outcome",
            "invocation_id": invocation_id,
            "status": status,
            "result": result if status == "completed" else None,
            "error": None if error is None else {"code": error.code, "message": error.message},
            "result_sha256": sha256_hex(canonical(result)) if status == "completed" else None,
            "artifact_refs": [],
        }
        self.send(payload)

    def executor(self) -> None:
        while True:
            message = self.jobs.get()
            if message is None:
                return
            invocation_id = message["invocation_id"]
            with self.state_lock:
                if invocation_id in self.cancel_requested:
                    self.states[invocation_id] = "cancelled"
                    cancelled = True
                else:
                    self.states[invocation_id] = "running"
                    cancelled = False
            if cancelled:
                self.outcome(invocation_id, "cancelled", error=ToolError("cancelled", "cancelled before start"))
                continue
            tool = self.tools[message["tool"]]
            try:
                check_arguments(tool.input_schema, message["arguments"])
                result = tool.run(message["arguments"], InvokeContext(message, self))
                final, status, error = result, "completed", None
            except ToolError as exc:
                final, status, error = None, "failed", exc
            except Exception as exc:  # the tool body raised
                final, status, error = None, "failed", ToolError("internal", f"{type(exc).__name__}: {exc}")
            with self.state_lock:
                self.states[invocation_id] = status
            self.outcome(invocation_id, status, final, error)

    def handle(self, message: dict[str, Any]) -> None:
        kind = message.get("type")
        if message.get("schema") != SCHEMA:
            self.send({"type": "fatal", "message": "unexpected schema"})
            return
        if kind == "describe":
            self.describe()
        elif kind == "invoke":
            invocation_id = message.get("invocation_id")
            if not isinstance(invocation_id, str) or not invocation_id:
                self.send({"type": "fatal", "message": "invoke without invocation_id"})
                return
            with self.state_lock:
                if invocation_id in self.states:
                    # The Host never re-sends an invocation; a duplicate is refused, not re-run.
                    duplicate = True
                else:
                    duplicate = False
                    self.states[invocation_id] = "queued"
            if duplicate:
                self.outcome(invocation_id, "failed", error=ToolError("invalid_arguments", "duplicate invocation_id"))
                return
            if message.get("tool") not in self.tools:
                with self.state_lock:
                    self.states[invocation_id] = "failed"
                self.outcome(invocation_id, "failed", error=ToolError("unavailable", "unknown tool"))
                return
            self.jobs.put(message)
        elif kind == "cancel":
            with self.state_lock:
                self.cancel_requested.add(message["invocation_id"])
        elif kind == "query":
            with self.state_lock:
                state = self.states.get(message["invocation_id"], "unknown_to_worker")
            if state == "queued":
                state = "running"
            self.send({"type": "query_result", "invocation_id": message["invocation_id"], "state": state})
        else:
            self.send({"type": "fatal", "message": f"unsupported message type {kind!r}"})

    def shutdown_on_eof(self) -> None:
        # The Host started this worker as its own process group, and tool
        # children stay in it. Killing the group ends every tool child and the
        # worker itself.
        try:
            sys.stdout.flush()
        finally:
            # Only when this worker leads its own group (as the Host starts it);
            # never signal a group this worker merely belongs to.
            if os.getpgrp() == os.getpid():
                os.killpg(os.getpgrp(), signal.SIGKILL)
            os._exit(0)

    def serve(self) -> None:
        threading.Thread(target=self.executor, name="openbox-tool-executor", daemon=True).start()
        stdin = sys.stdin.buffer
        while True:
            line = stdin.readline()
            if not line:
                self.shutdown_on_eof()
            line = line.strip()
            if not line:
                continue
            try:
                message = json.loads(line)
            except ValueError:
                self.send({"type": "fatal", "message": "invalid JSON line"})
                continue
            if not isinstance(message, dict):
                self.send({"type": "fatal", "message": "message must be an object"})
                continue
            self.handle(message)
