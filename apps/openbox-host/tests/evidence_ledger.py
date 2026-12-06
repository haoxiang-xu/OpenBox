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
    """Record ownership first (pid = pgid, profile root), fsynced, before any
    probe that could fail; then add the start time as a second line. A
    failure to write the ownership line raises, so the script stops and the
    supervisor cleans up instead of the Host going unrecorded."""
    ledger = os.environ.get("OPENBOX_EVIDENCE_LEDGER")
    if not ledger:
        return
    base = {"role": role, "pid": proc.pid, "pgid": proc.pid, "profile_root": str(Path(profile_root).resolve())}
    _append(ledger, {**base, "start_time": None})
    try:
        started = _start_time(proc.pid)
    except Exception:
        started = None
    if started:
        _append(ledger, {**base, "start_time": started})


def _append(ledger: str, entry: dict) -> None:
    with open(ledger, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")
        f.flush()
        os.fsync(f.fileno())
