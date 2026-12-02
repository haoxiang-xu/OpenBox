"""Check real opt-in Host diagnostics, fixture binding and TUI over a PTY."""

import argparse
import json
from pathlib import Path
import subprocess
import os

from pty_smoke import F10, control, fixture_host, terminal
from pty_regression import read_render


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--bun", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--node", type=Path, required=True)
    args = parser.parse_args()
    host, bun = args.host.resolve(), args.bun.resolve()
    with fixture_host(host) as (_, record):
        bootstrap = json.loads(record)
        hello = control(bootstrap, "negotiate")
        assert hello["offline_diagnostics"] == {"status": "not_requested"}
        assert hello["binding"]["bundle_id"] == "c1-fixture-v1"

    invalid = subprocess.run([host, "--offline-engine-diagnostics", "relative", str(args.node)],
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=5)
    assert invalid.returncode != 0 and not invalid.stdout

    with fixture_host(host, (Path("/nonexistent-openbox-artifacts"), args.node)) as (_, record):
        hello = control(json.loads(record), "negotiate")
        assert [row["status"] for row in hello["offline_diagnostics"]["engines"]] == ["unavailable", "unavailable"]
        assert "/nonexistent" not in json.dumps(hello)

    with fixture_host(host, (args.artifacts, args.node)) as (_, record):
        bootstrap = json.loads(record)
        hello = control(bootstrap, "negotiate")
        results = hello["offline_diagnostics"]
        assert results["status"] == "initialize_only"
        assert [row["status"] for row in results["engines"]] == ["initialized_offline", "initialized_offline"]
        assert [row["protocol_version"] for row in results["engines"]] == [1, 1]
        assert hello["binding"]["bundle_id"] == "c1-fixture-v1"
        assert control(bootstrap, "negotiate")["offline_diagnostics"] == results
        with terminal(bun, record) as (tty, _, _):
            read_render(tty, lambda output: b"Offline diagnostics only" in output and b"F2 Run" in output,
                        "offline diagnostics alongside fixture controls")
            os.write(tty, F10)
    print("PASS real Host/TUI: opt-in initialize-only diagnostics; fixture binding preserved")


if __name__ == "__main__":
    main()
