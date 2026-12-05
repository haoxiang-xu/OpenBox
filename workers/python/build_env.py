"""Build the pinned Python tool environment `env.python.core` (offline).

Layout of the output directory (consumed by the Host, goose_dev::env):
  <out>/uv.lock          Unchain's own uv.lock at the pinned commit (the lock of record)
  <out>/venv/            interpreter + closure (Unchain non-editable, openbox_py_worker)
  <out>/build.json       how it was built (inputs only; the Host computes digests itself)

Network is never used: `uv` runs with --offline and fails if a wheel is not in
the local cache. Run with the interpreter you want pinned:

  python3 -I workers/python/build_env.py --unchain-repo ../unchain \
      --unchain-commit 4276d71a811c1229915843bed60c5b3273dd74a4 \
      --python /opt/homebrew/bin/python3.12 --out <dir>
"""

from __future__ import annotations

import argparse
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    print("+", " ".join(cmd), file=sys.stderr)
    return subprocess.run(cmd, check=True, **kw)


def main() -> None:
    p = argparse.ArgumentParser()
    p.add_argument("--unchain-repo", required=True)
    p.add_argument("--unchain-commit", required=True)
    p.add_argument("--python", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--uv", default=shutil.which("uv") or "uv")
    a = p.parse_args()
    if len(a.unchain_commit) != 40:
        sys.exit("--unchain-commit must be a full 40-character commit")
    out = Path(a.out).resolve()
    if out.exists():
        sys.exit(f"{out} exists; environments are immutable, choose a new directory")
    src = out / "src" / "unchain"
    src.mkdir(parents=True)
    archive = subprocess.run(
        ["git", "-C", a.unchain_repo, "archive", "--format=tar", a.unchain_commit],
        check=True,
        capture_output=True,
    ).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(src, filter="data")
    env = dict(os.environ, UV_PROJECT_ENVIRONMENT=str(out / "venv"), UV_OFFLINE="1", UV_NO_CONFIG="1")
    run(
        [a.uv, "sync", "--frozen", "--offline", "--no-dev", "--no-editable", "--project", str(src), "--python", a.python],
        env=env,
    )
    run(
        [a.uv, "pip", "install", "--offline", "--no-deps", "--python", str(out / "venv" / "bin" / "python"), str(HERE)],
        env=env,
    )
    shutil.copyfile(src / "uv.lock", out / "uv.lock")
    # The source tree was only needed to build; the installed closure is what runs.
    shutil.rmtree(out / "src")
    (out / "build.json").write_text(
        json.dumps(
            {
                "environment_id": "env.python.core",
                "unchain_commit": a.unchain_commit,
                "python": a.python,
                "worker_source": str(HERE),
            },
            indent=2,
        )
        + "\n"
    )
    print(out)


if __name__ == "__main__":
    main()
