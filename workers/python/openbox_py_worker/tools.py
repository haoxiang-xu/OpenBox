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
        if isinstance(result, dict) and set(result) == {"error"}:
            raise ToolError("denied" if "outside" in str(result["error"]) else "invalid_arguments", str(result["error"]))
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
    """Test-only: block inside a tool with a running child process group."""

    def block(args: dict[str, Any], ctx: InvokeContext) -> Any:
        # Children never inherit the protocol pipes.
        child = subprocess.Popen(
            ["/bin/sleep", "600"],
            start_new_session=True,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
        )
        # start_new_session=True makes the child its own group leader.
        ctx.register_child_group(child.pid)
        marker = args.get("pid_file")
        if marker:
            with open(marker, "w", encoding="utf-8") as handle:
                handle.write(f"{os.getpid()} {child.pid}\n")
        try:
            while child.poll() is None:
                time.sleep(0.05)
        finally:
            ctx.release_child_group(child.pid)
        return {"exit": child.returncode}

    return [
        Tool(
            "test_block_py",
            "Test-only: run /bin/sleep 600 in its own group and wait.",
            {"type": "object", "additionalProperties": False, "properties": {"pid_file": {"type": "string"}}},
            RESULT_SCHEMA,
            "exec",
            [],
            block,
        )
    ]
