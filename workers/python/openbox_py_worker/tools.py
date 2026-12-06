"""Retained Python tools for the Goose dev experiment.

`read` and `write` call Unchain's builtin CoreToolkit methods directly
(goose-architecture.md section 7.4). No Unchain Agent, KernelLoop,
ToolExecutionHarness or RunState is constructed. The read-before-write rule is
kept by pushing a ToolExecutionContext whose session_id is the OpenBox binding
revision plus the caller (Goose session) ID, so `read` and `write` from the same
session share one read-snapshot store.
"""

from __future__ import annotations

import os
import subprocess
import threading
import time
from typing import Any

from .protocol import InvokeContext, Tool, ToolError

READ_SCHEMA = {
    "type": "object",
    "additionalProperties": False,
    "required": ["path"],
    "properties": {
        "path": {"type": "string", "description": "Absolute path inside the workspace"},
        "offset": {"type": "integer", "minimum": 0},
        "limit": {"type": "integer", "minimum": 1},
    },
}
WRITE_SCHEMA = {
    "type": "object",
    "additionalProperties": False,
    "required": ["path", "content"],
    "properties": {
        "path": {"type": "string", "description": "Absolute path inside the workspace"},
        "content": {"type": "string"},
    },
}
RESULT_SCHEMA = {"type": "object"}

# Refusal texts of the pinned CoreToolkit coding backend that are policy, not
# argument, problems: workspace confinement and the read-before-write rule.
_DENIED_MARKERS = (
    "outside all workspace roots",
    "must be fully read before",
    "was only partially read",
    "changed since it was last read",
)


def producer_refusal(result: Any) -> ToolError | None:
    """Map a CoreToolkit refusal to a worker error.

    The pinned coding backend reports every refusal by returning a dict with a
    string ``error`` and, usually, extra fields such as ``path``,
    ``file_kind`` or ``skipped`` (it never raises and never returns ``error``
    on success). Any such dict is a refusal; nothing was read or written.
    """
    if not isinstance(result, dict):
        return None
    error = result.get("error")
    if error is None:
        return None
    message = str(error)
    code = "denied" if any(marker in message for marker in _DENIED_MARKERS) else "invalid_arguments"
    return ToolError(code, message)


def core_tools(workspace_roots: list[str]) -> list[Tool]:
    from unchain.tools.models import ToolExecutionContext
    from unchain.toolkits.builtin.core.core import CoreToolkit

    toolkit = CoreToolkit(workspace_roots=workspace_roots)
    lock = threading.Lock()

    def call(method: str, args: dict[str, Any], ctx: InvokeContext) -> Any:
        session = f"{ctx.binding_rev}:{ctx.caller.get('id', '')}"
        context = ToolExecutionContext(
            session_id=session,
            run_id=ctx.invocation_id,
            provider="",
            model="",
            iteration=0,
            tool_name=method,
            call_id=ctx.invocation_id,
        )
        with lock:
            toolkit.push_execution_context(context)
            try:
                result = getattr(toolkit, method)(**args)
            finally:
                toolkit.pop_execution_context()
        refusal = producer_refusal(result)
        if refusal is not None:
            raise refusal
        if isinstance(result, dict):
            # Unchain-side presentation data (diff artifacts) is not part of the tool result.
            result = {k: v for k, v in result.items() if not k.startswith("_")}
        return result

    return [
        Tool(
            "read",
            "Read a UTF-8 file by absolute path inside the workspace. offset is a 0-based line offset; limit is a line count.",
            READ_SCHEMA,
            RESULT_SCHEMA,
            "read",
            ["workspace"],
            lambda args, ctx: call("read", args, ctx),
        ),
        Tool(
            "write",
            "Create or fully overwrite a UTF-8 text file by absolute path inside the workspace. Existing files must be fully read first.",
            WRITE_SCHEMA,
            RESULT_SCHEMA,
            "write",
            ["workspace"],
            lambda args, ctx: call("write", args, ctx),
        ),
    ]


def test_tools() -> list[Tool]:
    """Test-only: block inside a tool that has a running child process."""

    def block(args: dict[str, Any], ctx: InvokeContext) -> Any:
        # Tool children stay in the worker's process group (no new session), so
        # the worker on EOF and the Host supervisor on worker loss can kill them
        # with the group. They never inherit the protocol pipes.
        child = subprocess.Popen(
            ["/bin/sleep", "600"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
        )
        marker = args.get("pid_file")
        if marker:
            with open(marker, "w", encoding="utf-8") as handle:
                handle.write(f"{os.getpid()} {child.pid}\n")
        while child.poll() is None:
            time.sleep(0.05)
        return {"exit": child.returncode}

    return [
        Tool(
            "test_block_py",
            "Test-only: run /bin/sleep 600 and wait.",
            {"type": "object", "additionalProperties": False, "properties": {"pid_file": {"type": "string"}}},
            RESULT_SCHEMA,
            "exec",
            [],
            block,
        )
    ]
