"""Launch a local fixture Host and attach OpenTUI over its private bootstrap pipe."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import time

APP_DIR = Path(__file__).resolve().parent
DEFAULT_HOST = APP_DIR.parents[1] / "target/debug/openbox-host"
BOOTSTRAP_LIMIT = 4096
BOOTSTRAP_TIMEOUT = 5


def read_host_bootstrap(pipe, timeout=None):
    deadline = time.monotonic() + (BOOTSTRAP_TIMEOUT if timeout is None else timeout)
    record = bytearray()
    while len(record) < BOOTSTRAP_LIMIT:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([pipe], [], [], remaining)[0]:
            raise RuntimeError("The Host did not finish its bootstrap record.")
        part = os.read(pipe.fileno(), BOOTSTRAP_LIMIT - len(record))
        if not part:
            break
        record.extend(part)
        if b"\n" in part:
            if record.count(b"\n") != 1 or not record.endswith(b"\n"):
                break
            json.loads(record)
            return bytes(record)
    raise RuntimeError("The Host did not provide a bounded bootstrap record.")


@contextlib.contextmanager
def fixture_host(executable, diagnostics=None):
    with tempfile.TemporaryFile() as diagnostic_output:
        host = subprocess.Popen(
            [executable, *(["--offline-engine-diagnostics", *map(str, diagnostics)] if diagnostics else [])], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=diagnostic_output,
        )
        try:
            yield host, read_host_bootstrap(host.stdout, timeout=60 if diagnostics else None)
        finally:
            host.stdout.close()
            if host.poll() is None:
                host.terminate()
                try:
                    host.wait(timeout=30 if diagnostics else 3)
                except subprocess.TimeoutExpired:
                    host.kill()
                    host.wait()


def attach_ui(bun, bootstrap, **stdio):
    read_fd, write_fd = os.pipe()
    try:
        with os.fdopen(write_fd, "wb") as output:
            output.write(bootstrap)
        environment = {
            name: value for name, value in stdio.pop("env", os.environ).items()
            if name.lower() not in {"http_proxy", "https_proxy", "all_proxy"}
        }
        return subprocess.Popen(
            [
                "/bin/sh",
                "-c",
                'exec 3<&"$1"; shift; exec "$@"',
                "openbox-bootstrap",
                str(read_fd),
                bun,
                "--no-env-file",
                "src/main.jsx",
            ],
            cwd=APP_DIR,
            pass_fds=(read_fd,),
            env=environment,
            **stdio,
        )
    finally:
        os.close(read_fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, default=DEFAULT_HOST)
    parser.add_argument("--bun", default=shutil.which("bun"))
    parser.add_argument("--offline-engine-diagnostics", nargs=2, metavar=("ARTIFACT_DIR", "NODE"), type=Path)
    options = parser.parse_args()
    if not options.bun:
        parser.error("Bun 1.3.14 is required. Supply its path with --bun.")
    if options.offline_engine_diagnostics and not all(path.is_absolute() for path in options.offline_engine_diagnostics):
        parser.error("Offline diagnostics require absolute artifact directory and Node paths.")
    if not os.isatty(0) or not os.isatty(1):
        parser.error("OpenTUI requires a terminal on stdin and stdout.")

    try:
        with fixture_host(options.host.resolve(), options.offline_engine_diagnostics) as (host, bootstrap):
            while True:
                with attach_ui(options.bun, bootstrap) as ui:
                    status = ui.wait()
                if status:
                    return status
                if host.poll() is not None:
                    print("The Host exited. Start the launcher again to open a new session.")
                    return 1
                choice = input("Host is running. Enter to reattach, or q to stop it: ")
                if choice.strip().lower() == "q":
                    return 0
    except (KeyboardInterrupt, EOFError):
        return 0
    except (OSError, RuntimeError, ValueError):
        print("Could not start the Host or OpenTUI. Check the executables and locked dependencies.")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
