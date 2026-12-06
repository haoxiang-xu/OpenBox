"""Sampling supervisor for one actual-Host evidence step (PuPu#522).

Usage:
  supervise_batch.py <log> <timeout_s> <rss_cap_mb> <ledger> -- cmd...

`cmd` (an evidence script) is started as the leader of a new process group,
with OPENBOX_EVIDENCE_LEDGER=<ledger> in its environment. The script records
every OpenBox Host it starts in the ledger (evidence_ledger.py: ownership line
first, start time after); each Host records its Goose and worker groups in
`<profile_root>/children.json` as it starts them.

Groups watched (and the only ones ever signalled)
* the script's own group (the script and what it runs in that group, such as
  the worker-environment builds);
* every group whose leader's parent is a member of a watched group, found at
  every sample and throughout cleanup, so a Host is watched even before its
  ledger line exists, and its Goose/workers before their children record;
* every Host group in the ledger and every Goose/worker group in those Hosts'
  children records.
Identity is (pid, start time). A group counts as this batch's only with
evidence: a member seen earlier still runs with the start time it had then,
or the recorded leader runs with its recorded start time. If the recorded
leader's pid now has another start time and no earlier member remains, the
group is never signalled. A watched group seen with live processes but no evidence (for example a
provisional ledger row whose start time never arrived and whose parent could
not be verified) is recorded as an error, so the result is `unconfirmed`;
such a group is upgraded as soon as its parent can be verified. An unreadable ledger or children record is a cleanup
error (result `unconfirmed`), never "no processes".

Supervision is sampling, not an exact stop: every 2 s one `ps` call (10 s
limit) gives the total RSS of all watched groups; the RSS cap and the timeout
(monotonic clock) are checked at each sample, so a stop can come up to one
interval plus one `ps` limit late. Spikes between samples are missed.

Stop and cleanup (every exit: normal end, failure, timeout, RSS cap, monitor
error, SIGINT/SIGTERM/SIGHUP to this supervisor, which only set a flag)
1. SIGTERM to the script's group, up to 30 s: the script's exit handler stops
   its Hosts in order (each Host stops its Goose and workers).
2. Every Host group still this batch's: SIGTERM, up to 20 s, then SIGKILL.
3. Every other watched group still this batch's (Goose, workers): SIGTERM,
   up to 10 s, then SIGKILL.
   Discovery keeps running in every step, so groups started during a grace
   period are included.
4. Reap the script, then re-check every watched group (up to 10 s, still
   discovering).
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
    """{pid: (pgid, rss_kb, start_time, ppid)}. Raises if ps fails or times out."""
    out = subprocess.run(["/bin/ps", "-A", "-o", "pid=,pgid=,ppid=,rss=,lstart="], capture_output=True,
                         text=True, timeout=PS_TIMEOUT_S, check=True).stdout
    table = {}
    for line in out.splitlines():
        parts = line.split(None, 4)
        if len(parts) == 5:
            table[int(parts[0])] = (int(parts[1]), int(parts[3]), " ".join(parts[4].split()), int(parts[2]))
    return table


def table_or_none(errors):
    try:
        return ps_table()
    except Exception as e:
        errors.append(f"ps: {type(e).__name__}")
        return None


class Watch:
    """One process group this batch may own."""

    def __init__(self, role, pgid, leader_pid, leader_start):
        self.role, self.pgid, self.leader_pid = role, pgid, leader_pid
        self.leader_start = " ".join(leader_start.split()) if leader_start else None
        self.members = set()  # (pid, start time) seen in this group

    def rows(self, table):
        return [pid for pid, row in table.items() if row[0] == self.pgid]

    def note_members(self, table):
        for pid in self.rows(table):
            self.members.add((pid, table[pid][2]))

    def status(self, table, script=None):
        """'empty' | 'ours' | 'unknown' from one ps table (None: ps failed)."""
        if self.role == "script" and script is not None and script.poll() is None:
            return "ours"
        if (self.role == "script" and script is not None and table is not None
                and table.get(script.pid, (None,))[0] == self.pgid and getattr(script, "_reaped", False) is False):
            # Our own child, exited but not reaped yet: its pid cannot have been
            # reused, so this group is still ours.
            return "ours"
        if table is None:
            return "unknown"
        pids = self.rows(table)
        if not pids:
            return "empty"
        if any((p, table[p][2]) in self.members for p in pids):
            return "ours"
        leader = table.get(self.leader_pid)
        if leader and self.leader_start and leader[0] == self.pgid and leader[2] == self.leader_start:
            return "ours"
        return "unknown"  # no evidence, or the recorded identity is contradicted


def discover(ledger_path, watches, table, errors):
    """Add groups (never removes): children of watched members (from `table`),
    ledger Hosts, and the Goose/worker groups in their children records."""
    known = {w.pgid: w for w in watches}

    def add(role, pgid, pid, start):
        if not isinstance(pgid, int) or pgid <= 1:
            return
        if pgid not in known:
            known[pgid] = Watch(role, pgid, pid, start)
            watches.append(known[pgid])
        elif start and not known[pgid].leader_start and known[pgid].leader_pid == pid:
            known[pgid].leader_start = " ".join(start.split())

    if table is not None:
        # A new group is claimed only through a parent that is still the very
        # member seen before: same pid AND same start time, and still in that
        # watched group. A recycled parent pid claims nothing.
        member_of = {}
        for w in watches:
            for m in w.members:
                member_of[m] = w
        for pid, (pgid, _, start, ppid) in table.items():
            if pgid != pid:
                continue
            existing = known.get(pgid)
            # Only new groups, or known ones still without any verified
            # identity (a provisional ledger row whose start time never came).
            if existing is not None and (existing.members or existing.leader_start):
                continue
            parent = table.get(ppid)
            if parent is None:
                continue
            owner = member_of.get((ppid, parent[2]))
            if owner is None or parent[0] != owner.pgid:
                continue
            if existing is None:
                add(f"child-of:{owner.role}", pgid, pid, start)
            known[pgid].members.add((pid, start))
    profiles = []
    try:
        lines = Path(ledger_path).read_text().splitlines()
    except Exception as e:
        errors.append(f"ledger unreadable: {type(e).__name__}")
        lines = []
    for line in lines:
        try:
            e = json.loads(line)
            add(e.get("role", "host"), e["pgid"], e["pid"], e.get("start_time"))
            profiles.append(Path(e["profile_root"]))
        except Exception:
            errors.append("ledger line unreadable")
    for root in dict.fromkeys(profiles):
        children = root / "children.json"
        if not children.exists():
            continue  # the Host has not started a child yet
        try:
            records = json.loads(children.read_text())
        except Exception:
            errors.append(f"children record unreadable: {children}")
            continue
        for c in records if isinstance(records, list) else []:
            add(c.get("role", "child"), c.get("pgid"), c.get("pid"), c.get("start_time"))


def observe(watches, ledger, script, errors):
    t = table_or_none(errors)
    discover(ledger, watches, t, errors)
    if t is not None:
        for w in watches:
            if w.status(t, script) == "ours":
                w.note_members(t)
    return t


def stop_groups(select, watches, ledger, script, grace, errors):
    """Stop the selected groups that are this batch's; keeps discovering."""
    t = observe(watches, ledger, script, errors)
    targets = [w for w in watches if select(w) and w.status(t, script) == "ours"]
    for w in targets:
        try:
            os.killpg(w.pgid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        except Exception as e:
            errors.append(f"TERM {w.role}/{w.pgid}: {type(e).__name__}")
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        t = observe(watches, ledger, script, errors)
        targets = [w for w in watches if select(w) and w.status(t, script) == "ours"]
        if not targets:
            return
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
        while script.poll() is None:
            if stop_requested:
                reason = f"stop requested {stop_requested}"
                break
            table = ps_table()
            discover(ledger, watches, table, errors)
            total = 0
            for w in watches:
                st = w.status(table, script)
                if st == "ours":
                    w.note_members(table)
                    total += sum(table[p][1] for p in w.rows(table))
                elif st == "unknown" and w.rows(table):
                    # A watched group with live processes but no verified
                    # identity: its memory is not counted and it cannot be
                    # stopped safely, so the batch cannot be confirmed.
                    note = f"unverified live group {w.role}/{w.pgid}"
                    if note not in errors:
                        errors.append(note)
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
                is_script = lambda w: w.role == "script"
                is_host = lambda w: w.role.startswith(("host", "probe", "child-of:script"))
                stop_groups(is_script, watches, ledger, script, SCRIPT_GRACE_S, errors)
                stop_groups(is_host, watches, ledger, script, HOST_GRACE_S, errors)
                stop_groups(lambda w: not is_script(w) and not is_host(w), watches, ledger, script, CHILD_GRACE_S, errors)
                try:
                    script.wait(timeout=CHILD_GRACE_S)
                    script._reaped = True
                except Exception as e:
                    errors.append(f"reap: {type(e).__name__}")
                deadline = time.monotonic() + RECHECK_S
                while True:
                    table = table_or_none(errors)
                    discover(ledger, watches, table, errors)
                    left = [{"role": w.role, "pgid": w.pgid, "pids": (w.rows(table) if table is not None else None)}
                            for w in watches if table is None or w.rows(table)]
                    if not left or time.monotonic() >= deadline:
                        break
                    time.sleep(0.5)
                result = "confirmed_empty" if not left and not errors else "unconfirmed"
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
