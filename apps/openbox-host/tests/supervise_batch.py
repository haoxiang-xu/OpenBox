"""Sampling supervisor for one actual-Host evidence step (PuPu#522).

Usage:
  supervise_batch.py <log> <timeout_s> <rss_cap_mb> <ledger> -- cmd...

`cmd` (an evidence script) is started as the leader of a new process group,
with OPENBOX_EVIDENCE_LEDGER=<ledger> in its environment. The script records
every OpenBox Host it starts in the ledger (evidence_ledger.py); each Host
records its Goose and worker groups in `<profile_root>/children.json`.

Groups watched (and the only ones ever signalled)
* the script's own group (the script and anything it runs in its group, such
  as the worker-environment builds);
* every Host group in the ledger;
* every Goose/worker group in those Hosts' children records.
A group is treated as this batch's only with evidence: its recorded leader
still has the start time recorded for it, or `ps` shows a member PID this
supervisor saw in that group earlier. Without evidence (gone, or the number
reused) it is never signalled; if it still has processes, the result is
`unconfirmed`.

Supervision is sampling, not an exact stop: every 2 s one `ps` call (10 s
limit) gives the total RSS of all watched groups; the RSS cap and the
timeout (monotonic clock) are checked at each sample, so a stop can come up
to one interval plus one `ps` limit late. Spikes between samples are missed.

Stop and cleanup (every exit: normal end, failure, timeout, RSS cap, monitor
error, SIGINT/SIGTERM/SIGHUP to this supervisor, which only set a flag)
1. SIGTERM to the script's group, up to 30 s: the script's own exit handler
   stops its Hosts in order (each Host stops its Goose and workers).
2. Every Host group still this batch's: SIGTERM, up to 20 s, then SIGKILL.
3. Every Goose/worker group still this batch's: SIGTERM, up to 10 s, then
   SIGKILL.
4. Reap the script, then re-check every watched group (up to 10 s).
Errors are collected, never raised. Result `confirmed_empty` or `unconfirmed`
with what is left; one JSON line is always printed.
Exit codes: 0 passed and confirmed; 1 script failed; 2 stopped; 3 cleanup
unconfirmed. Not handled: SIGKILL of this supervisor, or a machine crash.
"""
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

SAMPLE_S = 2.0
PS_TIMEOUT_S = 10.0
SCRIPT_GRACE_S = 30.0
HOST_GRACE_S = 20.0
CHILD_GRACE_S = 10.0
RECHECK_S = 10.0

stop_requested = None


def on_signal(signum, _frame):
    global stop_requested
    stop_requested = signal.Signals(signum).name


def ps_table():
    """{pid: (pgid, rss_kb, start_time)}. Raises if ps fails or times out."""
    out = subprocess.run(["/bin/ps", "-A", "-o", "pid=,pgid=,rss=,lstart="], capture_output=True,
                         text=True, timeout=PS_TIMEOUT_S, check=True).stdout
    table = {}
    for line in out.splitlines():
        parts = line.split(None, 3)
        if len(parts) == 4:
            table[int(parts[0])] = (int(parts[1]), int(parts[2]), " ".join(parts[3].split()))
    return table


class Watch:
    """One process group this batch may own: role, pgid, recorded leader."""

    def __init__(self, role, pgid, leader_pid, leader_start):
        self.role, self.pgid = role, pgid
        self.leader_pid = leader_pid
        self.leader_start = " ".join(leader_start.split()) if leader_start else None
        self.members = set()

    def rows(self, table):
        return [pid for pid, (pg, _, _) in table.items() if pg == self.pgid]

    def status(self, table, script=None):
        """'empty' | 'ours' | 'unknown' from one ps table (None: ps failed)."""
        if self.role == "script" and script is not None and script.poll() is None:
            return "ours"
        if table is None:
            return "unknown"
        pids = self.rows(table)
        if not pids:
            return "empty"
        leader = table.get(self.leader_pid)
        if leader and self.leader_start and leader[0] == self.pgid and leader[2] == self.leader_start:
            return "ours"
        if any(p in self.members for p in pids):
            return "ours"
        return "unknown"


def discover(ledger_path, watches):
    """Add Host groups from the ledger and Goose/worker groups from each
    Host's children record. Never removes anything."""
    known = {w.pgid for w in watches}
    try:
        lines = Path(ledger_path).read_text().splitlines() if Path(ledger_path).exists() else []
    except Exception:
        lines = []
    for line in lines:
        try:
            e = json.loads(line)
        except Exception:
            continue
        if e.get("pgid") not in known:
            watches.append(Watch(e.get("role", "host"), e["pgid"], e["pid"], e.get("start_time")))
            known.add(e["pgid"])
        children = Path(e.get("profile_root", "")) / "children.json"
        try:
            records = json.loads(children.read_text())
        except Exception:
            continue
        for c in records if isinstance(records, list) else []:
            pgid, pid = c.get("pgid"), c.get("pid")
            if isinstance(pgid, int) and pgid > 1 and pgid not in known:
                watches.append(Watch(c.get("role", "child"), pgid, pid, c.get("start_time")))
                known.add(pgid)


def stop_groups(watches, script, grace, errors):
    def table_or_none():
        try:
            return ps_table()
        except Exception as e:
            errors.append(f"ps: {type(e).__name__}")
            return None

    targets = [w for w in watches if w.status(table_or_none(), script) == "ours"]
    for w in targets:
        try:
            os.killpg(w.pgid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        except Exception as e:
            errors.append(f"TERM {w.role}/{w.pgid}: {type(e).__name__}")
    deadline = time.monotonic() + grace
    while targets and time.monotonic() < deadline:
        t = table_or_none()
        targets = [w for w in targets if w.status(t, script) == "ours"]
        if targets:
            time.sleep(0.5)
    for w in targets:
        try:
            os.killpg(w.pgid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except Exception as e:
            errors.append(f"KILL {w.role}/{w.pgid}: {type(e).__name__}")


def main():
    log, timeout_s, cap_mb, ledger = sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
    cmd = sys.argv[sys.argv.index("--") + 1:]
    for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, on_signal)
    start = time.monotonic()
    if stop_requested:
        print(json.dumps({"started": False, "stopped_by": f"stop requested {stop_requested}"}))
        sys.exit(2)
    Path(ledger).write_text("")
    script, watches, errors = None, [], []
    peak_mb, reason, result, left = 0.0, None, "nothing_started", []
    try:
        env = dict(os.environ, OPENBOX_EVIDENCE_LEDGER=str(Path(ledger).resolve()))
        with open(log, "w") as out:
            script = subprocess.Popen(cmd, stdout=out, stderr=subprocess.STDOUT, start_new_session=True, env=env)
        watches.append(Watch("script", script.pid, script.pid, None))
        watches[0].members.add(script.pid)
        while script.poll() is None:
            if stop_requested:
                reason = f"stop requested {stop_requested}"
                break
            discover(ledger, watches)
            table = ps_table()
            total = 0
            for w in watches:
                if w.status(table, script) == "ours":
                    pids = w.rows(table)
                    w.members.update(pids)
                    total += sum(table[p][1] for p in pids)
            peak_mb = max(peak_mb, total / 1024)
            if total / 1024 > cap_mb:
                reason = f"rss_cap {total / 1024:.0f}MB > {cap_mb:.0f}MB (sampled, all watched groups)"
                break
            if time.monotonic() - start > timeout_s:
                reason = f"timeout {timeout_s:.0f}s (sampled)"
                break
            time.sleep(SAMPLE_S)
    except Exception as e:
        reason = reason or f"monitor_error {type(e).__name__}"
    finally:
        if script is not None:
            try:
                discover(ledger, watches)
                stop_groups([w for w in watches if w.role == "script"], script, SCRIPT_GRACE_S, errors)
                discover(ledger, watches)  # Hosts may have written records late
                stop_groups([w for w in watches if w.role.startswith(("host", "probe"))], script, HOST_GRACE_S, errors)
                stop_groups([w for w in watches if not w.role.startswith(("script", "host", "probe"))], script, CHILD_GRACE_S, errors)
                try:
                    script.wait(timeout=CHILD_GRACE_S)
                except Exception as e:
                    errors.append(f"reap: {type(e).__name__}")
                deadline = time.monotonic() + RECHECK_S
                while True:
                    try:
                        table = ps_table()
                    except Exception as e:
                        table = None
                        errors.append(f"recheck ps: {type(e).__name__}")
                    left = [{"role": w.role, "pgid": w.pgid, "pids": (w.rows(table) if table else None)}
                            for w in watches if table is None or w.rows(table)]
                    if not left or time.monotonic() >= deadline:
                        break
                    time.sleep(0.5)
                result = "confirmed_empty" if not left and not any(e.startswith("recheck") for e in errors) else "unconfirmed"
            except Exception as e:
                errors.append(f"cleanup: {type(e).__name__}")
                result = "unconfirmed"
    summary = {
        "started": script is not None, "pid": script.pid if script else None,
        "script_exit": script.returncode if script else None,
        "seconds": round(time.monotonic() - start, 1), "peak_sampled_rss_mb_all_groups": round(peak_mb),
        "groups_watched": [{"role": w.role, "pgid": w.pgid} for w in watches],
        "stopped_by": reason, "cleanup": result, "left": left, "cleanup_errors": errors,
    }
    print(json.dumps(summary))
    if script is not None and result != "confirmed_empty":
        sys.exit(3)
    if reason is not None or script is None:
        sys.exit(2)
    sys.exit(0 if script.returncode == 0 else 1)


if __name__ == "__main__":
    main()
