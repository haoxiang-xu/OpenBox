"""Process-group ledger for the actual-Host evidence scripts (PuPu#522).

Every OpenBox Host an evidence script starts runs in its own process group
(start_new_session), and the Host starts Goose and each worker in further
groups of their own, recorded in `<profile_root>/children.json`. None of
those groups belongs to the script's own group, so an outer supervisor
cannot see them by PGID alone.

When `OPENBOX_EVIDENCE_LEDGER` names a file, `register()` appends one JSON
line per Host the script starts: its pid (= pgid), the process start time
read right after the start, and the Host's profile root, where the Host keeps
the children record for its Goose and worker groups. The supervisor
(supervise_batch.py) reads the ledger and those records to sample memory
and to stop exactly these groups. Without the variable nothing is written.
"""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path


def _start_time(pid: int) -> str | None:
    out = subprocess.run(["/bin/ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True, timeout=10)
    s = out.stdout.strip()
    return s or None


def register(proc: subprocess.Popen, profile_root: Path | str, role: str) -> None:
    ledger = os.environ.get("OPENBOX_EVIDENCE_LEDGER")
    if not ledger:
        return
    entry = {
        "role": role,
        "pid": proc.pid,
        "pgid": proc.pid,  # started with start_new_session
        "start_time": _start_time(proc.pid),
        "profile_root": str(Path(profile_root).resolve()),
    }
    with open(ledger, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")
        f.flush()
        os.fsync(f.fileno())
