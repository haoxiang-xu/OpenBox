"""Entry point: python -I -m openbox_py_worker --workspace-root <dir> [--workspace-root <dir>...]"""

from __future__ import annotations

import argparse

from .protocol import Worker
from .tools import core_tools, test_tools


def main() -> None:
    parser = argparse.ArgumentParser(prog="openbox_py_worker")
    parser.add_argument("--workspace-root", action="append", required=True)
    parser.add_argument("--environment-id", default="env.python.core")
    # Test-only tools change the tool list, so their descriptors never match the
    # production environment record and admission refuses such a worker.
    parser.add_argument("--test-tools", action="store_true")
    args = parser.parse_args()
    tools = core_tools(args.workspace_root)
    if args.test_tools:
        tools += test_tools()
    Worker(args.environment_id, tools).serve()


if __name__ == "__main__":
    main()
