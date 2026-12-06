"""#522 S1 evidence: actual Python and Rust workers behind the actual Host core and gateway.

Label: actual-worker. No Goose, model, provider, credential or network is used; the
MCP client below plays the part Goose will play in S2. Not a *_offline.py file on
purpose: it needs the local uv cache to build the Python environment offline, which
a hosted runner does not have.

Usage (from the repository root, on macOS arm64):
  python3 -I apps/openbox-host/tests/goose_dev_tools_actual.py \
      <openbox-host binary> <unchain repo> <python3.12> <out dir>

The out dir receives evidence.json (every case with its observations), the built
environments, their pinned records, the probe journals and worker stderr logs.
"""

from __future__ import annotations

import atexit
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

REPO = Path(__file__).resolve().parents[3]
UNCHAIN_COMMIT = "4276d71a811c1229915843bed60c5b3273dd74a4"
OPEN = build_opener(ProxyHandler({}))
CASES: list[dict] = []


def case(name: str, ok: bool, **observed) -> None:
    CASES.append({"case": name, "pass": bool(ok), **observed})
    print(("PASS " if ok else "FAIL ") + name, flush=True)


def sha256_file(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def wait_gone(pids: list[int], seconds: float) -> dict:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and any(alive(p) for p in pids):
        time.sleep(0.05)
    return {str(p): (not alive(p)) for p in pids}


import importlib.util as _ilu
_spec = _ilu.spec_from_file_location("evidence_ledger", Path(__file__).resolve().parent / "evidence_ledger.py")
evidence_ledger = _ilu.module_from_spec(_spec)
_spec.loader.exec_module(evidence_ledger)

LIVE_HOSTS: list = []


def _stop_live_hosts() -> None:
    """On any exit (including a failed assertion), stop every probe Host this
    script started and did not stop; its workers exit on stdin EOF."""
    for proc in LIVE_HOSTS:
        if proc.poll() is None:
            try:
                proc.send_signal(signal.SIGTERM)
                proc.wait(timeout=20)
            except Exception:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except Exception:
                    pass


atexit.register(_stop_live_hosts)


class Probe:
    def __init__(self, host: Path, config: dict, root: Path, name: str) -> None:
        self.cfg_path = root / f"{name}.config.json"
        self.cfg_path.write_text(json.dumps(config, indent=2))
        self.proc = subprocess.Popen(
            [str(host), "--goose-dev-tools-probe", str(self.cfg_path)],
            stdout=subprocess.PIPE,
            stderr=open(root / f"{name}.host.stderr.log", "w"),
            text=True,
            start_new_session=True,
        )
        LIVE_HOSTS.append(self.proc)
        evidence_ledger.register(self.proc, config["profile_root"], f"probe:{name}")
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError(f"probe {name} did not start")
        self.boot = json.loads(line)
        (root / f"{name}.boot.json").write_text(json.dumps(self.boot, indent=2))
        self.mcp_url = self.boot["gateway"]["uri"]
        # Goose's credential (inside the extension declaration) and the control
        # credential (only in the Host bootstrap line) are different by design.
        self.auth = self.boot["gateway"]["headers"]["Authorization"]
        self.control = self.boot["control"]["endpoint"]
        self.control_auth = "Bearer " + self.boot["control"]["token"]
        self.n = 0

    def post(self, url: str, body: dict, timeout: float = 60, auth: str | None = None) -> tuple[int, dict]:
        if auth is None:
            auth = self.control_auth if url.startswith(self.control) else self.auth
        req = Request(url, data=json.dumps(body).encode(), headers={"Authorization": auth, "Content-Type": "application/json"}, method="POST")
        try:
            with OPEN.open(req, timeout=timeout) as r:
                return r.status, json.load(r)
        except HTTPError as e:
            raw = e.read()
            return e.code, (json.loads(raw) if raw else {})

    def rpc(self, method: str, params: dict | None = None, timeout: float = 60) -> dict:
        self.n += 1
        body = {"jsonrpc": "2.0", "id": self.n, "method": method}
        if params is not None:
            body["params"] = params
        return self.post(self.mcp_url, body, timeout)[1]

    def records(self) -> dict:
        return self.post(self.control + "/v1/dev/tools/records", {})[1]

    def record_for(self, pred) -> dict | None:
        for r in self.records()["invocations"]:
            if pred(r):
                return r
        return None

    def wait_pending(self, tool: str, seen: set[str], seconds: float = 20) -> dict:
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            for r in self.records()["invocations"]:
                a = r.get("approval")
                if r["tool"] == tool and a and a["decision"] == "pending" and r["invocation_id"] not in seen:
                    seen.add(r["invocation_id"])
                    return r
            time.sleep(0.05)
        raise RuntimeError(f"no pending approval for {tool}")

    def respond(self, r: dict, decision: str, **override) -> tuple[int, dict]:
        body = {
            "binding_id": r["binding_id"],
            "binding_generation": r["binding_generation"],
            "invocation_id": r["invocation_id"],
            "approval_id": r["approval"]["approval_id"],
            "arguments_sha256": r["arguments_sha256"],
            "decision": decision,
        }
        body.update(override)
        return self.post(self.control + "/v1/dev/tools/respond", body)

    def stop(self) -> dict:
        self.proc.send_signal(signal.SIGTERM)
        out = self.proc.stdout.read()
        self.proc.wait(timeout=30)
        lines = [l for l in out.splitlines() if l.strip()]
        return json.loads(lines[-1]) if lines else {}


def call_async(probe: Probe, tool: str, args: dict, timeout: float = 60):
    """Run tools/call in a thread so the test can act while it waits."""
    import threading

    box: dict = {}

    def go():
        try:
            box["reply"] = probe.rpc("tools/call", {"name": tool, "arguments": args}, timeout)
        except Exception as e:  # connection dropped by a killed Host
            box["error"] = repr(e)

    t = threading.Thread(target=go, daemon=True)
    t.start()
    return t, box


def main() -> None:
    host, unchain_repo, python, out = (Path(a).resolve() for a in sys.argv[1:5])
    out.mkdir(parents=True, exist_ok=False)
    envs = out / "envs"
    envs.mkdir()
    # 1. Build the environments from the committed sources, offline.
    subprocess.run([sys.executable, "-I", str(REPO / "workers/python/build_env.py"), "--unchain-repo", str(unchain_repo), "--unchain-commit", UNCHAIN_COMMIT, "--python", str(python), "--out", str(envs / "py")], check=True)
    subprocess.run([str(REPO / "workers/rust/build_env.sh"), str(envs / "rs")], check=True)
    subprocess.run([str(REPO / "workers/rust/build_env.sh"), str(envs / "rs-test"), "--test-tools"], check=True)
    records = out / "records"
    records.mkdir()
    pins = {
        "py": ["python", "env.python.core", envs / "py", []],
        "py-test": ["python", "env.python.test", envs / "py", ["--test-tools", "--environment-id", "env.python.test"]],
        "rs": ["rust", "env.rust.core", envs / "rs", []],
        "rs-test": ["rust", "env.rust.test", envs / "rs-test", ["--environment-id", "env.rust.test"]],
    }
    for key, (lang, env_id, d, extra) in pins.items():
        subprocess.run([str(host), "--goose-dev-pin-env", lang, env_id, str(d), str(records / f"{key}.json"), *extra], check=True)
    rec = {k: json.loads((records / f"{k}.json").read_text()) for k in pins}

    ws = out / "workspace"
    (ws / "notes").mkdir(parents=True)
    readme = ws / "README.md"
    readme.write_text("OpenBox Goose dev experiment workspace.\n")
    ws_real = ws.resolve()

    def config(profile: str, env_keys: list[str], **kw) -> dict:
        c = {
            "profile_root": str(out / "profiles" / profile),
            "binding_id": "binding-s1",
            "binding_rev": "binding-rev-1",
            "caller_id": "goose-session-s1",
            "workspace_root": str(ws_real),
            "environments": [{"record": str(records / f"{k}.json"), "dir": str(pins[k][2]), "extra_args": pins[k][3]} for k in env_keys],
            "policy_revision": "policy-1",
            "needs_approval": ["read", "write", "file_sha256"],
            "deny": [],
            "approval_ttl_ms": 4000,
            "cancel_grace_ms": 1500,
            "sibling": False,
        }
        c.update(kw)
        return c

    # ---------------- main binding: production tool set ----------------
    p = Probe(host, config("main", ["py", "rs", "rs-test"]), out, "main")
    seen: set[str] = set()
    workers = {w["environment_id"]: w for w in p.boot["workers"]}
    py_proc = workers["env.python.core"]["describe"]["process"]
    rs_proc = workers["env.rust.core"]["describe"]["process"]
    venv = str((envs / "py" / "venv").resolve())
    unchain_files = [m for m in py_proc["modules"] if m["name"].startswith("unchain.toolkits.builtin.core")]
    case(
        "provenance: actual interpreter, sys.path and imported module files of the Python worker; Rust binary digest",
        sha256_file(Path(py_proc["executable"])) == rec["py"]["runtime"]["executable_sha256"]
        and all(m["file"] and m["file"].startswith(venv) for m in unchain_files)
        and any(x.startswith(venv) for x in py_proc["sys_path"])
        and sha256_file(Path(rs_proc["executable"])) == rec["rs"]["runtime"]["executable_sha256"],
        python_executable=py_proc["executable"],
        python_sys_path=py_proc["sys_path"],
        unchain_core_module_files=unchain_files,
        rust_executable=rs_proc["executable"],
        env_revisions={k: v["revision"] for k, v in rec.items()},
    )
    forbidden = {"unchain.agent", "unchain.agent.agent", "unchain.kernel", "unchain.kernel.loop", "unchain.kernel.state", "unchain.tools.execution"}
    loaded = {m["name"] for m in py_proc["modules"]}
    case("import audit: no Unchain Agent/KernelLoop/RunState/ToolExecutionHarness module loaded in the Python worker", not (loaded & forbidden), unchain_modules_loaded=sorted(x for x in loaded if x.startswith("unchain")))

    init = p.rpc("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "s1-evidence", "version": "1"}})
    listed = p.rpc("tools/list", {})
    names = sorted(t["name"] for t in listed["result"]["tools"])
    case("gateway tools/list serves Python and Rust tools in one list", names == ["file_sha256", "read", "test_block", "write"] and init["result"]["serverInfo"]["name"] == "openbox", tools=names)

    # approve Rust file_sha256
    t, box = call_async(p, "file_sha256", {"path": str(ws_real / "README.md")})
    r_hash = p.wait_pending("file_sha256", seen)
    code, body = p.respond(r_hash, "approve")
    t.join(30)
    result = json.loads(box["reply"]["result"]["content"][0]["text"])
    expected = hashlib.sha256(readme.read_bytes()).hexdigest()
    case("approve Rust file_sha256 through the gateway; result recomputed independently", code == 200 and result["sha256"] == expected and box["reply"]["result"]["isError"] is False, reply=box["reply"], independent_sha256=expected)

    # approve Python write
    target = ws_real / "notes" / "hash.txt"
    t, box = call_async(p, "write", {"path": str(target), "content": expected + "\n"})
    r_write = p.wait_pending("write", seen)
    p.respond(r_write, "approve")
    t.join(30)
    case("approve Python write through the gateway; file read back independently", target.read_text() == expected + "\n" and box["reply"]["result"]["isError"] is False, reply=box["reply"])

    # Real CoreToolkit refusals (pinned producer error objects carry extra
    # fields such as `path`) must become worker failures, never successes.
    def approved_call(tool: str, args: dict) -> tuple[dict, dict]:
        t, box = call_async(p, tool, args)
        r = p.wait_pending(tool, seen)
        p.respond(r, "approve")
        t.join(30)
        rec_ = p.record_for(lambda x: x["invocation_id"] == r["invocation_id"])
        return box.get("reply", {}), rec_

    def refused(reply: dict, rec_: dict, code: str) -> bool:
        o = rec_.get("outcome") or {}
        return (
            reply.get("result", {}).get("isError") is True
            and o.get("status") == "failed"
            and (o.get("error") or {}).get("code") == code
            and rec_.get("dispatch", {}).get("sent") is True
        )

    readme_before = readme.read_bytes()
    reply, rec_r = approved_call("write", {"path": str(ws_real / "README.md"), "content": "overwritten without a read\n"})
    case(
        "real CoreToolkit refusal: write to an existing file not read first is a failed (denied) outcome, file unchanged",
        refused(reply, rec_r, "denied") and readme.read_bytes() == readme_before,
        reply=reply, outcome=rec_r.get("outcome"),
    )
    missing_parent = ws_real / "no-such-dir" / "x.txt"
    reply, rec_r = approved_call("write", {"path": str(missing_parent), "content": "x"})
    case(
        "real CoreToolkit refusal: write under a nonexistent parent is a failed (invalid_arguments) outcome, nothing created",
        refused(reply, rec_r, "invalid_arguments") and not missing_parent.parent.exists(),
        reply=reply, outcome=rec_r.get("outcome"),
    )
    outside = out / "outside-workspace.txt"
    reply, rec_r = approved_call("write", {"path": str(outside), "content": "x"})
    case(
        "real CoreToolkit refusal: write outside the workspace is a failed (denied) outcome, nothing created",
        refused(reply, rec_r, "denied") and not outside.exists(),
        reply=reply, outcome=rec_r.get("outcome"),
    )
    outside_read = out / "outside-read.txt"
    outside_read.write_text("not in the workspace\n")
    reply, rec_r = approved_call("read", {"path": str(outside_read)})
    case(
        "real CoreToolkit refusal: read outside the workspace is a failed (denied) outcome",
        refused(reply, rec_r, "denied"),
        reply=reply, outcome=rec_r.get("outcome"),
    )
    reply_read, rec_read = approved_call("read", {"path": str(ws_real / "README.md")})
    new_text = "README rewritten after a full read.\n"
    reply_write, rec_write = approved_call("write", {"path": str(ws_real / "README.md"), "content": new_text})
    case(
        "valid read then write of the same existing file succeeds; content read back independently",
        reply_read.get("result", {}).get("isError") is False
        and (rec_read.get("outcome") or {}).get("status") == "completed"
        and reply_write.get("result", {}).get("isError") is False
        and (rec_write.get("outcome") or {}).get("status") == "completed"
        and readme.read_text() == new_text,
        read_reply=reply_read, write_reply=reply_write,
    )
    readme.write_text("OpenBox Goose dev experiment workspace.\n")

    # deny Python write
    denied_path = ws_real / "notes" / "denied.txt"
    t, box = call_async(p, "write", {"path": str(denied_path), "content": "x"})
    r_deny = p.wait_pending("write", seen)
    p.respond(r_deny, "deny")
    t.join(30)
    rec_deny = p.record_for(lambda r: r["invocation_id"] == r_deny["invocation_id"])
    case(
        "deny Python write: nothing dispatched, file absent, Goose-side reply is an error",
        not denied_path.exists() and box["reply"]["result"]["isError"] is True and rec_deny["outcome"]["status"] == "denied" and rec_deny["dispatch"] is None,
        record=rec_deny,
    )

    # foreign / stale / mismatched / already-decided approvals
    t, box = call_async(p, "file_sha256", {"path": str(ws_real / "README.md")})
    r4 = p.wait_pending("file_sha256", seen)
    refusals = {
        "foreign_binding": p.respond(r4, "approve", binding_id="binding-other"),
        "stale_generation": p.respond(r4, "approve", binding_generation=r4["binding_generation"] + 1),
        "foreign_approval_id": p.respond(r4, "approve", approval_id="0" * 32),
        "arguments_mismatch": p.respond(r4, "approve", arguments_sha256="0" * 64),
    }
    still = p.record_for(lambda r: r["invocation_id"] == r4["invocation_id"])
    p.respond(r4, "approve")
    t.join(30)
    again = p.respond(r4, "approve")
    case(
        "foreign, stale, mismatched and repeated approvals are refused and change nothing",
        [v[1].get("refused") for v in refusals.values()] == ["approval_foreign", "approval_stale_generation", "approval_foreign", "approval_arguments_mismatch"]
        and still["approval"]["decision"] == "pending"
        and again[1].get("refused") == "approval_already_decided",
        refusals={k: v[1] for k, v in refusals.items()},
        after_decided=again[1],
    )

    # direct entry equivalence (AC-069)
    gw = p.record_for(lambda r: r["invocation_id"] == r_hash["invocation_id"])
    d_t, d_box = None, {}
    import threading

    def direct():
        d_box["reply"] = p.post(p.control + "/v1/dev/tools/direct", {"caller_id": "direct-s1", "tool": "file_sha256", "arguments": {"path": str(ws_real / "README.md")}})[1]

    d_t = threading.Thread(target=direct, daemon=True)
    d_t.start()
    r_direct = p.wait_pending("file_sha256", seen)
    p.respond(r_direct, "approve")
    d_t.join(30)
    dr = p.record_for(lambda r: r["invocation_id"] == r_direct["invocation_id"])
    case(
        "direct call and gateway call of the same tool produce equivalent records",
        dr["caller"]["kind"] == "direct" and gw["caller"]["kind"] == "goose_gateway" and dr["arguments_sha256"] == gw["arguments_sha256"] and dr["outcome"]["result_sha256"] == gw["outcome"]["result_sha256"] and dr["env_rev"] == gw["env_rev"],
        gateway_record=gw,
        direct_record=dr,
    )

    # approval expiry
    t, box = call_async(p, "file_sha256", {"path": str(ws_real / "README.md")})
    r_exp = p.wait_pending("file_sha256", seen)
    time.sleep(4.5)
    t.join(10)
    late_answer = p.respond(r_exp, "approve")
    rexp = p.record_for(lambda r: r["invocation_id"] == r_exp["invocation_id"])
    case(
        "approval expiry: outcome denied, nothing dispatched, a later answer is refused",
        rexp["approval"]["decision"] == "expired" and rexp["outcome"]["status"] == "denied" and rexp["dispatch"] is None and late_answer[1].get("refused") in ("approval_expired", "approval_already_decided"),
        record=rexp,
        late_answer=late_answer[1],
    )

    # cancel during approval
    t, box = call_async(p, "write", {"path": str(ws_real / "notes" / "cancel.txt"), "content": "x"})
    r_c = p.wait_pending("write", seen)
    p.post(p.control + "/v1/dev/tools/cancel", {"invocation_id": r_c["invocation_id"]})
    t.join(10)
    rc = p.record_for(lambda r: r["invocation_id"] == r_c["invocation_id"])
    case(
        "cancel during approval: approval cancelled, outcome cancelled, nothing dispatched",
        rc["approval"]["decision"] == "cancelled" and rc["outcome"]["status"] == "cancelled" and rc["dispatch"] is None and not (ws_real / "notes" / "cancel.txt").exists(),
        record=rc,
    )

    # policy revision while an approval is open
    t, box = call_async(p, "write", {"path": str(ws_real / "notes" / "policy.txt"), "content": "x"})
    r_pol = p.wait_pending("write", seen)
    p.post(p.control + "/v1/dev/tools/policy", {"revision": "policy-2", "needs_approval": ["read", "write", "file_sha256"], "deny": []})
    t.join(10)
    reuse = p.respond(r_pol, "approve")
    rpol = p.record_for(lambda r: r["invocation_id"] == r_pol["invocation_id"])
    case(
        "a new policy revision cancels open approvals; the old approval cannot be used",
        rpol["approval"]["decision"] == "cancelled" and rpol["dispatch"] is None and reuse[1].get("refused") is not None and not (ws_real / "notes" / "policy.txt").exists(),
        record=rpol,
        reuse_answer=reuse[1],
    )
    p.post(p.control + "/v1/dev/tools/policy", {"revision": "policy-3", "needs_approval": ["read", "write", "file_sha256"], "deny": []})

    # cancel during execution -> late outcome (Rust test tool blocks with a child)
    pidf = out / "block1.pid"
    t, box = call_async(p, "test_block", {"pid_file": str(pidf)})
    deadline = time.monotonic() + 10
    while not pidf.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    worker_pid, child_pid = map(int, pidf.read_text().split())
    r_blk = p.record_for(lambda r: r["tool"] == "test_block" and r["outcome"] is None)
    p.post(p.control + "/v1/dev/tools/cancel", {"invocation_id": r_blk["invocation_id"]})
    t.join(10)
    pending_reply = box.get("reply")
    os.kill(child_pid, signal.SIGKILL)  # let the blocked tool finish on its own
    time.sleep(1.0)
    rblk = p.record_for(lambda r: r["invocation_id"] == r_blk["invocation_id"])
    case(
        "cancel during execution: caller answered cancelled, the worker's real outcome is recorded once as late",
        pending_reply is not None and pending_reply["result"]["isError"] is True and rblk["outcome"] is not None and rblk["late"] is True and rblk["dispatch"]["sent"] is True,
        caller_reply=pending_reply,
        record=rblk,
    )

    # worker SIGKILL after invoke -> unknown, never re-sent
    pidf2 = out / "block2.pid"
    t, box = call_async(p, "test_block", {"pid_file": str(pidf2)})
    deadline = time.monotonic() + 10
    while not pidf2.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    wpid, cpid = map(int, pidf2.read_text().split())
    os.kill(wpid, signal.SIGKILL)
    t.join(10)
    r_kill = p.record_for(lambda r: r["tool"] == "test_block" and r["outcome"] and r["outcome"]["status"] == "unknown")
    time.sleep(0.5)
    blocks = [r for r in p.records()["invocations"] if r["tool"] == "test_block"]
    child_gone = wait_gone([cpid], 5)[str(cpid)]
    case(
        "worker killed after invoke: outcome unknown, reply is an error, nothing re-sent, and the tool's child process is killed with the worker's group (review defect 3)",
        r_kill is not None and box["reply"]["result"]["isError"] is True and len(blocks) == 2 and r_kill["dispatch"]["sent"] is True and child_gone,
        record=r_kill,
        reply=box.get("reply"),
        tool_child_gone=child_gone,
    )

    # review defect 1: Goose's credential cannot reach any control route
    goose_codes = {r: p.post(p.control + f"/v1/dev/tools/{r}", {}, auth=p.auth)[0] for r in ("records", "respond", "cancel", "direct", "policy")}
    mcp_base = p.mcp_url.rsplit("/mcp", 1)[0]
    on_gateway = {r: p.post(mcp_base + f"/v1/dev/tools/{r}", {}, auth=p.auth)[0] for r in ("records", "respond", "cancel", "direct", "policy")}
    control_on_mcp = p.post(p.mcp_url, {"jsonrpc": "2.0", "id": 99, "method": "tools/list"}, auth=p.control_auth)[0]
    case(
        "Goose's credential (the extension declaration header) is refused by every control route; control routes do not exist on the gateway listener; the control token is not accepted by /mcp (review defect 1)",
        set(goose_codes.values()) == {401} and set(on_gateway.values()) == {404} and control_on_mcp == 401 and p.boot["control"]["token"] not in json.dumps(p.boot["gateway"]),
        goose_token_on_control=goose_codes,
        control_routes_on_gateway_listener=on_gateway,
        control_token_on_mcp=control_on_mcp,
    )

    # review defect 2: the MCP client disconnects while its call waits for approval
    import socket
    from urllib.parse import urlsplit

    disc_path = ws_real / "notes" / "disconnect.txt"
    u = urlsplit(p.mcp_url)
    raw = json.dumps({"jsonrpc": "2.0", "id": 500, "method": "tools/call", "params": {"name": "write", "arguments": {"path": str(disc_path), "content": "x"}}})
    sock = socket.create_connection((u.hostname, u.port))
    sock.sendall((f"POST /mcp HTTP/1.1\r\nHost: {u.netloc}\r\nAuthorization: {p.auth}\r\nContent-Type: application/json\r\nContent-Length: {len(raw)}\r\n\r\n" + raw).encode())
    r_disc = p.wait_pending("write", seen)
    sock.close()
    time.sleep(1.0)
    after_disc = p.record_for(lambda r: r["invocation_id"] == r_disc["invocation_id"])
    late_approve = p.respond(r_disc, "approve")
    time.sleep(0.5)
    case(
        "MCP client disconnects during approval: the approval is cancelled, nothing is dispatched, a later approval is refused and the file is never written (review defect 2)",
        after_disc["approval"]["decision"] == "cancelled" and after_disc["outcome"]["status"] == "cancelled" and after_disc["dispatch"] is None and after_disc["late"] is False and late_approve[0] == 409 and not disc_path.exists(),
        record=after_disc,
        late_approve=late_approve[1],
    )

    stop = p.stop()
    case(
        "orderly stop: every worker exit observed and the processes are gone",
        all(e["exit"] == "exited" for e in stop["exits"]) and all(e["reaudit_at_stop"] in ("pass", "worker_lost") for e in stop["exits"]) and wait_gone([w["pid"] for w in p.boot["workers"]], 5) and all(wait_gone([w["pid"] for w in p.boot["workers"]], 0).values()),
        exits=stop["exits"],
    )
    (out / "main.records.json").write_text(json.dumps(stop["records"], indent=2))

    # ---------------- changed environment refused ----------------
    tampered = envs / "rs-tampered"
    shutil.copytree(envs / "rs", tampered)
    with open(tampered / "bin" / "openbox-rs-worker", "ab") as f:
        f.write(b"\0")
    lock_tampered = envs / "rs-lock-tampered"
    shutil.copytree(envs / "rs", lock_tampered)
    with open(lock_tampered / "Cargo.lock", "a") as f:
        f.write("\n# changed\n")
    cfg = config("tamper", ["rs"])
    cfg["environments"] = [
        {"record": str(records / "rs.json"), "dir": str(tampered), "extra_args": []},
        {"record": str(records / "rs.json"), "dir": str(lock_tampered), "extra_args": []},
        {"record": str(records / "py.json"), "dir": str(envs / "py"), "extra_args": ["--test-tools"]},
    ]
    tp = Probe(host, cfg, out, "tamper")
    reasons = [r["refused"] for r in tp.boot["refusals"]]
    case(
        "changed binary, changed lock and a worker with extra tools are refused before any invocation",
        tp.boot["workers"] == [] and reasons == ["environment_changed: runtime", "environment_changed: lock", "environment_changed: descriptors"],
        refusals=tp.boot["refusals"],
    )
    tp.stop()

    # ---------------- Host hard crash ----------------
    cp = Probe(host, config("crash", ["py-test", "rs-test"], sibling=True, needs_approval=[]), out, "crash")
    pid_py, pid_rs = out / "crash-py.pid", out / "crash-rs.pid"
    t1, b1 = call_async(cp, "test_block_py", {"pid_file": str(pid_py)})
    t2, b2 = call_async(cp, "test_block", {"pid_file": str(pid_rs)})
    deadline = time.monotonic() + 15
    while not (pid_py.exists() and pid_rs.exists()) and time.monotonic() < deadline:
        time.sleep(0.05)
    (wpy, cpy), (wrs, crs) = (tuple(map(int, f.read_text().split())) for f in (pid_py, pid_rs))
    sibling = cp.boot["sibling_pid"]
    lsof = subprocess.run(["/usr/sbin/lsof", "-p", str(sibling)], capture_output=True, text=True).stdout
    host_pid = cp.boot["host_pid"]
    os.kill(host_pid, signal.SIGKILL)
    gone = wait_gone([wpy, wrs, cpy, crs], 5)
    sib_alive = alive(sibling)
    case(
        "Host SIGKILL with both workers blocked inside a tool that has a child group: workers see stdin EOF, kill their groups and exit, while an unrelated child the Host started after them is still alive (it holds no pipe)",
        all(gone.values()) and sib_alive and "PIPE" not in lsof,
        gone=gone,
        sibling_alive=sib_alive,
        sibling_lsof_pipes=[l for l in lsof.splitlines() if "PIPE" in l],
    )
    os.kill(sibling, signal.SIGKILL)
    t1.join(5)
    t2.join(5)
    crashed_ids = sorted({r["invocation_id"] for r in (json.loads(l) for l in (out / "profiles/crash/invocations.jsonl").read_text().splitlines()) if r["outcome"] is None and r["dispatch"]})
    rp = Probe(host, config("crash", ["py-test", "rs-test"], needs_approval=[]), out, "crash-restart")
    terms = [c["termination"] for c in rp.boot["previous_children"]]
    time.sleep(1.0)
    redispatched = pid_py.read_text() != f"{wpy} {cpy}\n" or pid_rs.read_text() != f"{wrs} {crs}\n"
    after = rp.records()["invocations"]
    case(
        "next start: previous children confirmed gone, open invocations recorded unknown, nothing re-dispatched",
        set(terms) <= {"confirmed_gone", "confirmed_gone_pid_reused"} and len(terms) == 2 and sorted(rp.boot["recovered_unknown"]) == crashed_ids and len(crashed_ids) == 2 and not redispatched and after == [] and rp.boot["generation"] == 2,
        previous_children=rp.boot["previous_children"],
        recovered_unknown=rp.boot["recovered_unknown"],
    )
    rp.stop()

    # ---------------- orphaned tool child found at next start ----------------
    # Worker and Host SIGKILLed back to back, faster than the supervisor's exit
    # monitor (100 ms poll) can kill the worker's group: the tool child is left
    # alive in a group whose leader is dead, with no Host. The next start must
    # find and kill it. (SIGSTOP on the worker does not work for this: when the
    # Host dies the group becomes orphaned with a stopped member and the kernel
    # sends it SIGHUP, which already ends it.) If the monitor wins the race the
    # attempt is inconclusive and repeated.
    attempts = []
    for attempt in range(5):
        prof = f"orphan{attempt}"
        op = Probe(host, config(prof, ["py-test"], needs_approval=[]), out, prof)
        pid_o = out / f"{prof}.pid"
        call_async(op, "test_block_py", {"pid_file": str(pid_o)})
        deadline = time.monotonic() + 15
        while not (pid_o.exists() and pid_o.read_text().strip()) and time.monotonic() < deadline:
            time.sleep(0.05)
        wo, co = map(int, pid_o.read_text().split())
        os.kill(wo, signal.SIGKILL)
        os.kill(op.boot["host_pid"], signal.SIGKILL)
        time.sleep(0.5)
        orphan_alive_before = alive(co)
        attempts.append({"attempt": attempt, "orphan_alive_before_restart": orphan_alive_before})
        if not orphan_alive_before:
            continue
        orp = Probe(host, config(prof, ["py-test"], needs_approval=[]), out, prof + "-restart")
        orphan_gone_after = wait_gone([co], 5)[str(co)]
        prev = orp.boot["previous_children"]
        orp.stop()
        case(
            "next start finds a tool child orphaned in a dead worker's group (no Host, no worker) and kills it; never assumed killed",
            orphan_gone_after and len(prev) == 1 and prev[0]["termination"] == "signalled_and_confirmed_gone" and co in prev[0]["group_members_found"],
            attempts=attempts,
            previous_children=prev,
            recovered_unknown=orp.boot["recovered_unknown"],
        )
        break
    else:
        case("next start finds an orphaned tool child (inconclusive: the supervisor always won the race)", False, attempts=attempts)

    # ---------------- schema validation of produced samples ----------------
    journal_lines = []
    for prof in ("main", "crash"):
        journal_lines += [json.loads(l) for l in (out / "profiles" / prof / "invocations.jsonl").read_text().splitlines()]
    samples = out / "samples.json"
    samples.write_text(json.dumps({"invocation": journal_lines, "environment": list(rec.values()), "worker": [w["describe"] for w in p.boot["workers"]]}))
    validator = (
        "import json,sys,jsonschema;d=json.load(open(sys.argv[1]));sd=sys.argv[2];errs=[]\n"
        "for kind,name in (('invocation','invocation.v1'),('environment','tool-environment.v1'),('worker','worker-message.v1')):\n"
        " v=jsonschema.Draft202012Validator(json.load(open(f'{sd}/{name}.schema.json')))\n"
        " errs+=[f'{kind}: {e.message}' for x in d[kind] for e in v.iter_errors(x)]\n"
        "print(json.dumps(errs))"
    )
    # jsonschema comes from the pinned Python environment (Unchain depends on it).
    res = subprocess.run([str(envs / "py/venv/bin/python"), "-I", "-c", validator, str(samples), str(REPO / "docs/schemas/goose-dev")], capture_output=True, text=True, check=True)
    errors = json.loads(res.stdout)
    case("every produced invocation record, environment record and describe_result validates against the frozen S0 schemas", not errors, validated={"invocation_snapshots": len(journal_lines), "environment_records": len(rec), "describe_results": len(p.boot["workers"])}, errors=errors[:20])

    summary = {
        "label": "actual-worker",
        "host_binary": str(host),
        "host_binary_sha256": sha256_file(host),
        "repo_head": subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
        "repo_dirty": bool(subprocess.run(["git", "-C", str(REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip()),
        "unchain_commit": UNCHAIN_COMMIT,
        "python_running_this_script": sys.executable,
        "passed": sum(c["pass"] for c in CASES),
        "total": len(CASES),
        "cases": CASES,
    }
    (out / "evidence.json").write_text(json.dumps(summary, indent=2))
    print(f"{summary['passed']}/{summary['total']} passed")
    sys.exit(0 if summary["passed"] == summary["total"] else 1)


if __name__ == "__main__":
    main()
