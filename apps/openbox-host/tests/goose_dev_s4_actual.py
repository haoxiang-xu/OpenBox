"""#522 S4 runtime cases on the actual Goose (Goose process replacement and retirement).

Label: actual-goose. Offline: loopback fixture provider, Goose network-sandboxed,
no model or credential. Reuses the S2 harness (DevHost, Provider) and the S3
Builder helpers.

Cases (each owed by the project review / Code Owner for PR 16):
  R1  an old run's identity cannot answer an approval on the replaced process;
  R2  Stop while the replacement Goose is starting: no prompt, run cancelled;
  R3  Host SIGKILL after a replacement: the next start confirms every old
      Goose gone and none is left running;
  R4  Unknown-outcome retirement: the old run's pending approval is refused
      afterwards and nothing is dispatched;
  R5  release Host: refuses the tools probe, has no control route string, and
      a release `--dev-goose` Host completes a chat run on the fixture;
  R6  a refusal before the prompt (command prefix) shows no Goose identity.

Usage: python3 -I apps/openbox-host/tests/goose_dev_s4_actual.py \
         <debug openbox-host> <release openbox-host> <goose> <unchain repo> <python3.12> <out dir>
"""

from __future__ import annotations

import importlib.util
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
_s = importlib.util.spec_from_file_location("s2", REPO / "apps/openbox-host/tests/goose_dev_goose_actual.py")
s2 = importlib.util.module_from_spec(_s)
_s.loader.exec_module(s2)
_b = importlib.util.spec_from_file_location("s3", REPO / "apps/openbox-host/tests/goose_dev_builder_actual.py")
s3 = importlib.util.module_from_spec(_b)
_b.loader.exec_module(s3)
CASES = s2.CASES
case = s2.case


def all_gone(result):
    """wait_gone's answer: every pid confirmed gone."""
    if isinstance(result, dict):
        return all(v in (True, "gone") or v is True for v in result.values()) if result else True
    return bool(result)


def alive(pid):
    return pid is not None and s2.alive(pid)


def main() -> None:
    ctx = s2.Ctx()
    debug_host, release_host, ctx.goose, unchain_repo, python, ctx.out = (Path(a).resolve() for a in sys.argv[1:7])
    ctx.host = debug_host
    ctx.out.mkdir(parents=True, exist_ok=False)
    envs = ctx.out / "envs"
    envs.mkdir()
    subprocess.run([sys.executable, "-I", str(REPO / "workers/python/build_env.py"), "--unchain-repo", str(unchain_repo), "--unchain-commit", s2.UNCHAIN_COMMIT, "--python", str(python), "--out", str(envs / "py")], check=True)
    subprocess.run([str(REPO / "workers/rust/build_env.sh"), str(envs / "rs")], check=True)
    ctx.records = ctx.out / "records"
    ctx.records.mkdir()
    for key, lang, env_id, d in (("py", "python", "env.python.core", envs / "py"), ("rs", "rust", "env.rust.core", envs / "rs")):
        subprocess.run([str(ctx.host), "--goose-dev-pin-env", lang, env_id, str(d), str(ctx.records / f"{key}.json")], check=True)
    ctx.envdirs = {"py": envs / "py", "rs": envs / "rs"}
    ctx.ws = (ctx.out / "workspace").resolve()
    (ctx.ws / "notes").mkdir(parents=True)
    readme = ctx.ws / "README.md"
    readme.write_text("OpenBox Goose dev experiment workspace.\n")

    # ---------------- R1: old run identity vs the replaced process ----------------
    target = ctx.ws / "notes" / "r1.txt"
    p1 = s2.Provider([{"text": "chat first"}, {"tool": "write", "arguments": {"path": str(target), "content": "r1\n"}}, {"text": "written"}])
    h1 = s2.DevHost(ctx, "r1", p1)
    chat = h1.run("chat on the first process")
    b = s3.builder_start(h1, "copy", {"text": "write r1"})
    b = h1.wait(b["run_id"], lambda x: x.get("pending") is not None, 60)
    forged_code, forged = h1.respond(b, "approve", run_id=chat["run_id"], attempt_id=chat["attempt_id"])
    # The old run sees none of the new run's calls, and its Stop leaves them alone.
    old_view = h1.poll(chat["run_id"])
    h1.cancel(chat["run_id"])
    still_pending = h1.poll(b["run_id"])
    ok_code, _ = h1.respond(still_pending, "approve")
    done = h1.wait(b["run_id"], lambda x: x["status"] not in ("starting", "running", "waiting"), 60)
    h1.stop()
    case(
        "R1: after a Builder run replaced the chat's Goose, the old chat run's identity cannot answer the new run's approval (refused, nothing dispatched), the old run sees none of the new run's calls, and Stop on the old run leaves the new run's pending approval in place; the run's own answer then dispatches once",
        chat["status"] == "completed" and b["goose"]["pid"] != chat["goose"]["pid"] and forged_code == 409
        and all(inv["invocation_id"] not in {i["invocation_id"] for i in still_pending["invocations"]} for inv in old_view["invocations"])
        and old_view["invocations"] == []
        and still_pending.get("pending") is not None and still_pending["status"] == "waiting"
        and ok_code == 200 and done["status"] == "completed"
        and [r["dispatch"] is not None for r in done["invocations"]] == [True] and target.read_text() == "r1\n",
        forged_answer={"code": forged_code, "body": forged}, final=done["status"], invocations=len(done["invocations"]),
    )

    # ---------------- R2: Stop while the replacement Goose starts ----------------
    hold = ctx.out / "hold-r2"
    hold.mkdir()
    p2 = s2.Provider([{"text": "chat first"}, {"text": "never sent"}])
    h2 = s2.DevHost(ctx, "r2", p2, extra_env={"OPENBOX_GOOSE_DEV_TEST_HOLD": f"startup:{hold}"})
    first = h2.start("chat on the first process")
    deadline = time.monotonic() + 60
    while not (hold / "startup.held").exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    (hold / "startup.release").write_text("")
    first = h2.wait(first["run_id"], lambda x: x["status"] not in ("starting", "running", "waiting"), 60)
    old_pid = first["goose"]["pid"]
    # Re-arm the barrier for the replacement start.
    (hold / "startup.release").unlink()
    (hold / "startup.held").unlink()
    requests_before = len(p2.requests)
    rb = s3.builder_start(h2, "copy", {"text": "must not be prompted"})
    deadline = time.monotonic() + 60
    while not (hold / "startup.held").exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    held = (hold / "startup.held").exists()
    old_gone_at_hold = not alive(old_pid)
    h2.cancel(rb["run_id"])
    (hold / "startup.release").write_text("")
    rb = h2.wait(rb["run_id"], lambda x: x["status"] not in ("starting", "running", "waiting"), 60)
    time.sleep(1.0)
    h2.stop()
    case(
        "R2: Stop while the replacement Goose is starting (old process already stopped): the run ends cancelled, no prompt reaches the provider, nothing is dispatched",
        first["status"] == "completed" and held and old_gone_at_hold and rb["status"] == "cancelled"
        and len(p2.requests) == requests_before and rb["invocations"] == [] and rb["goose"]["process_state"] == "not_started",
        held=held, old_process_gone_at_hold=old_gone_at_hold, run=rb["status"], goose=rb["goose"],
        provider_requests_before=requests_before, provider_requests_after=len(p2.requests),
    )

    # ---------------- R3: Host SIGKILL after a replacement ----------------
    p3 = s2.Provider([{"text": "chat first"}, {"text": "builder second"}])
    h3 = s2.DevHost(ctx, "r3", p3, profile="r3")
    c3 = h3.run("chat")
    b3 = s3.builder_run(h3, "copy", {"text": "answer"})
    workers3 = [w["pid"] for w in h3.boot["workers"]]
    pids = [c3["goose"]["pid"], b3["goose"]["pid"]] + workers3
    h3.kill()
    gone = s2.wait_gone(pids, 15)
    h3b = s2.DevHost(ctx, "r3-restart", s2.Provider([{"text": "x"}]), profile="r3")
    prev = h3b.boot["previous_children"]
    h3b.stop()
    case(
        "R3: Host SIGKILL after a replacement: the replaced and the current Goose and the workers are gone; the next start's previous-children record is non-empty, lists the current Goose and every worker, and confirms each gone (none unknown)",
        c3["goose"]["pid"] != b3["goose"]["pid"] and all_gone(gone)
        and len(prev) > 0
        and {(p.get("previous") or {}).get("pid") for p in prev} >= {b3["goose"]["pid"], *workers3}
        and all(str(p.get("termination", "")).startswith(("confirmed_gone", "signalled_and_confirmed_gone")) for p in prev),
        gone=gone, previous_children=prev,
    )

    # ---------------- R4: Unknown retirement refuses the old pending approval ----------------
    target4 = ctx.ws / "notes" / "r4.txt"
    p4 = s2.Provider([{"tool": "write", "arguments": {"path": str(target4), "content": "r4\n"}}, {"text": "late"}])
    h4 = s2.DevHost(ctx, "r4", p4, extra_env={"OPENBOX_GOOSE_DEV_TEST_PROMPT_TIMEOUT_MS": "6000"})
    r4 = h4.start("write while nobody answers")
    r4 = h4.wait(r4["run_id"], lambda x: x.get("pending") is not None, 60)
    pending = r4
    end4 = h4.wait(r4["run_id"], lambda x: x["status"] not in ("starting", "running", "waiting"), 60)
    late_code, late = h4.respond(pending, "approve")
    time.sleep(1.0)
    after = h4.poll(r4["run_id"])
    h4.stop()
    inv = after["invocations"][0] if after["invocations"] else {}
    case(
        "R4: a run that ends outcome_unknown while its tool call waits for approval: the Goose is retired, the pending approval is cancelled, a later approve is refused and nothing is dispatched or written",
        end4["status"] == "outcome_unknown" and late_code == 409 and inv.get("dispatch") is None
        and (inv.get("approval") or {}).get("decision") == "cancelled" and not target4.exists() and not alive(end4["goose"]["pid"]),
        status=end4["status"], late_answer={"code": late_code, "body": late}, invocation=inv,
    )

    # ---------------- R6: a refusal before the prompt shows no Goose identity ----------------
    p6 = s2.Provider([{"text": "never"}])
    h6 = s2.DevHost(ctx, "r6", p6)
    warm = h6.run("start Goose with a plain chat")
    r6 = h6.run("!ls")
    h6.stop()
    case(
        "R6: a chat refused goose_command_prefix (after Goose is running) reports process_state not_started with no Goose session or pid, and sends no prompt",
        warm["status"] == "completed" and r6["status"] == "refused" and (r6["refusal"] or {}).get("code") == "goose_command_prefix"
        and r6["goose"] == {"session_id": None, "pid": None, "process_group": None, "process_state": "not_started"}
        and len(p6.scripted()) == 1,
        refusal=r6["refusal"], goose=r6["goose"],
    )

    # ---------------- R5: release Host ----------------
    probe = subprocess.run([str(release_host), "--goose-dev-tools-probe", str(ctx.out / "none.json")], capture_output=True, text=True, timeout=30)
    strings = subprocess.run(["/usr/bin/strings", str(release_host)], capture_output=True, text=True, timeout=120).stdout
    ctx.host = release_host
    p5 = s2.Provider([{"text": "release answer"}])
    h5 = s2.DevHost(ctx, "r5-release", p5)
    caps_code, caps = h5.post("/v1/dev/goose/capabilities", {})
    r5 = h5.run("hello from the release Host")
    h5.stop()
    ctx.host = debug_host
    case(
        "R5: the release Host refuses --goose-dev-tools-probe, contains no /v1/dev/tools/ route string, and as a --dev-goose Host completes a chat run on the fixture",
        probe.returncode != 0 and "debug builds only" in probe.stderr and "/v1/dev/tools/" not in strings
        and caps_code == 200 and r5["status"] == "completed" and (r5["output"] or {}).get("message") == "release answer",
        probe_exit=probe.returncode, probe_stderr=probe.stderr.strip()[-200:], release_host_sha256=s2.sha256_file(release_host),
        run=r5["status"],
    )

    summary = {
        "label": "actual-goose",
        "goose_binary_sha256": s2.sha256_file(ctx.goose),
        "host_binary_sha256": s2.sha256_file(debug_host),
        "release_host_binary_sha256": s2.sha256_file(release_host),
        "repo_head": subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
        "repo_dirty": bool(subprocess.run(["git", "-C", str(REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip()),
        "passed": sum(c["pass"] for c in CASES),
        "total": len(CASES),
        "cases": CASES,
    }
    (ctx.out / "evidence.json").write_text(json.dumps(summary, indent=2))
    print(f"{summary['passed']}/{summary['total']} passed")
    sys.exit(0 if summary["passed"] == summary["total"] else 1)


if __name__ == "__main__":
    main()
