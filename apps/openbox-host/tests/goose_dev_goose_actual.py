"""#522 S2 evidence, checkpoint A: the actual Goose v1.61.1 binary behind the actual Host
dev API (`--dev-goose`), actual Python/Rust workers, and a loopback fixture provider.

Label: actual-goose. Offline: Goose runs network-sandboxed (loopback only); the provider is
`apps/openbox-offline-fixture/goose_provider.py`, a scripted OpenAI-compatible stub, not a model.
No credential, vendor account or real model is used.

Usage (repository root, macOS arm64, debug Host build for the fault-injection cases):
  python3 -I apps/openbox-host/tests/goose_dev_goose_actual.py \
      <openbox-host> <goose binary> <unchain repo> <python3.12> <out dir>
"""

from __future__ import annotations

import atexit
import hashlib
import importlib.util
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

REPO = Path(__file__).resolve().parents[3]
UNCHAIN_COMMIT = "4276d71a811c1229915843bed60c5b3273dd74a4"
OPEN = build_opener(ProxyHandler({}))
CASES: list[dict] = []
SNAPSHOTS: list[dict] = []
CAPABILITIES: list[dict] = []
_spec = importlib.util.spec_from_file_location("goose_provider", REPO / "apps/openbox-offline-fixture/goose_provider.py")
gp = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gp)


def case(name: str, ok: bool, **observed) -> None:
    CASES.append({"case": name, "pass": bool(ok), **observed})
    print(("PASS " if ok else "FAIL ") + name, flush=True)


def sha256_file(p: Path) -> str:
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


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
    return {str(p): not alive(p) for p in pids}


def children_of(pid: int) -> list[str]:
    out = subprocess.run(["/bin/ps", "-A", "-o", "pid=,ppid=,command="], capture_output=True, text=True).stdout
    return [l.strip() for l in out.splitlines() if len(l.split()) > 2 and l.split()[1] == str(pid)]


class Provider:
    def __init__(self, script: list[dict], delay: float = 0.0):
        self.srv = gp.create(script, delay=delay)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.host = f"http://127.0.0.1:{self.srv.server_port}"

    @property
    def requests(self) -> list[dict]:
        return list(self.srv.requests)

    def scripted(self) -> list[dict]:
        return [r for r in self.requests if r["scripted"]]


import importlib.util as _ilu
_spec = _ilu.spec_from_file_location("evidence_ledger", Path(__file__).resolve().parent / "evidence_ledger.py")
evidence_ledger = _ilu.module_from_spec(_spec)
_spec.loader.exec_module(evidence_ledger)

LIVE_HOSTS: list = []


def _stop_live_hosts() -> None:
    """On any exit (including a failed assertion), stop every Host this script
    started and did not stop: SIGTERM for an orderly stop, then SIGKILL. Goose
    and the workers exit with their Host (stdin EOF)."""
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


class DevHost:
    def __init__(self, ctx: "Ctx", name: str, provider: Provider | None, envs=("py", "rs"), needs_approval=("write", "file_sha256", "read"), profile: str | None = None, extra_env: dict | None = None, provider_name: str = "openai", goose_binary: Path | None = None, approval_ttl_ms: int = 60000, cfg_override: dict | None = None, provider_host: str | None = None, workspace: Path | None = None):
        self.ctx = ctx
        self.name = name
        self.profile_root = ctx.out / "profiles" / (profile or name)
        cfg = {
            "profile_id": "dev-profile-s2",
            "profile_root": str(self.profile_root),
            "goose_binary": str(goose_binary or ctx.goose),
            "workspace_root": str(workspace or ctx.ws),
            "environments": [{"record": str(ctx.records / f"{k}.json"), "dir": str(ctx.envdirs[k])} for k in envs],
            "policy_revision": "policy-s2",
            "needs_approval": list(needs_approval),
            "deny": [],
            "approval_ttl_ms": approval_ttl_ms,
            "cancel_grace_ms": 1500,
            "provider": {"name": provider_name, "model": "gpt-4o", "host": provider_host or (provider.host if provider else "http://127.0.0.1:9"), "base_path": "v1/chat/completions", "api_key": "fixture-not-a-secret"},
            "max_tokens": 512,
            "context_limit": 8192,
        }
        cfg.update(cfg_override or {})
        path = ctx.out / f"{name}.devconfig.json"
        path.write_text(json.dumps(cfg, indent=2))
        env = {"PATH": "/usr/bin:/bin", "HOME": str(ctx.out / "host-home")}
        env.update(extra_env or {})
        self.proc = subprocess.Popen([str(ctx.host), "--dev-goose", str(path)], stdout=subprocess.PIPE, stderr=open(ctx.out / f"{name}.host.stderr.log", "w"), text=True, env=env, start_new_session=True)
        LIVE_HOSTS.append(self.proc)
        evidence_ledger.register(self.proc, self.profile_root, f"host:{name}")
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError(f"dev host {name} did not start")
        self.boot = json.loads(line)
        (ctx.out / f"{name}.boot.json").write_text(json.dumps(self.boot, indent=2))
        self.endpoint, self.token = self.boot["endpoint"], self.boot["token"]
        self.session = f"sess-{name}"
        self.n = 0

    def post(self, path: str, body: dict, timeout: float = 60) -> tuple[int, dict]:
        req = Request(self.endpoint + path, data=json.dumps(body).encode(), headers={"Authorization": "Bearer " + self.token, "Content-Type": "application/json"}, method="POST")
        try:
            with OPEN.open(req, timeout=timeout) as r:
                v = json.load(r)
                if isinstance(v, dict) and v.get("schema") == "openbox.goose_dev.run.v1":
                    SNAPSHOTS.append(v)
                return r.status, v
        except HTTPError as e:
            raw = e.read()
            return e.code, (json.loads(raw) if raw else {})

    def start(self, text: str, run_id: str | None = None) -> dict:
        self.n += 1
        run_id = run_id or f"run-{self.name}-{self.n}"
        code, snap = self.post("/v1/dev/goose/start", {"schema": "openbox.goose_dev.start.v1", "profile_id": "dev-profile-s2", "session_id": self.session, "run_id": run_id, "request_id": f"req-{run_id}", "workspace_root": str(self.ctx.ws), "chat": {"text": text}})
        assert code == 200, (code, snap)
        return snap

    def poll(self, run_id: str) -> dict:
        return self.post("/v1/dev/goose/poll", {"profile_id": "dev-profile-s2", "session_id": self.session, "run_id": run_id})[1]

    def respond(self, snap: dict, decision: str, **override) -> tuple[int, dict]:
        p = snap["pending"]
        body = {"schema": "openbox.goose_dev.respond.v1", "profile_id": "dev-profile-s2", "session_id": snap["session_id"], "run_id": snap["run_id"], "attempt_id": snap["attempt_id"], "interaction_id": p["interaction_id"], "arguments_sha256": p["arguments_sha256"], "decision": decision}
        body.update(override)
        return self.post("/v1/dev/goose/respond", body)

    def cancel(self, run_id: str) -> dict:
        return self.post("/v1/dev/goose/cancel", {"profile_id": "dev-profile-s2", "session_id": self.session, "run_id": run_id})[1]

    def run(self, text: str, decide=lambda p: "approve", seconds: float = 90) -> dict:
        """Start a run and answer each approval with decide(pending) until it ends."""
        snap = self.start(text)
        run_id = snap["run_id"]
        answered = set()
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            snap = self.poll(run_id)
            if snap["status"] in ("completed", "failed", "cancelled", "refused", "outcome_unknown"):
                return snap
            p = snap.get("pending")
            if p and p["interaction_id"] not in answered:
                answered.add(p["interaction_id"])
                self.respond(snap, decide(p))
            time.sleep(0.1)
        raise RuntimeError(f"run {run_id} did not finish: {snap}")

    def wait(self, run_id: str, pred, seconds: float = 30) -> dict:
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            snap = self.poll(run_id)
            if pred(snap):
                return snap
            time.sleep(0.05)
        raise RuntimeError(f"condition not reached for {run_id}: {snap}")

    def stop(self) -> dict:
        self.proc.send_signal(signal.SIGTERM)
        out = self.proc.stdout.read()
        self.proc.wait(timeout=60)
        lines = [l for l in out.splitlines() if l.strip()]
        rep = json.loads(lines[-1]) if lines else {}
        (self.ctx.out / f"{self.name}.stop.json").write_text(json.dumps(rep, indent=2))
        return rep

    def kill(self) -> None:
        os.kill(self.boot["host_pid"], signal.SIGKILL)
        self.proc.wait(timeout=10)


class Ctx:
    pass


def stop_at(ctx: "Ctx", phase: str) -> dict:
    """Stop a run while the Host is held at `phase`, then release it."""
    hold = ctx.out / f"hold-{phase}"
    hold.mkdir()
    pv = Provider([{"text": "second run after the stopped one"}])
    hx = DevHost(ctx, f"stop-{phase}", pv, extra_env={"OPENBOX_GOOSE_DEV_TEST_HOLD": f"{phase}:{hold}"})
    first = hx.start("this prompt must never reach Goose")
    deadline = time.monotonic() + 60
    while not (hold / f"{phase}.held").exists() and time.monotonic() < deadline:
        time.sleep(0.02)
    held = (hold / f"{phase}.held").exists()
    t0 = time.monotonic()
    stop_snap = hx.cancel(first["run_id"])
    stop_seconds = round(time.monotonic() - t0, 3)
    requests_while_held = len(pv.requests)
    (hold / f"{phase}.release").write_text("")
    end = hx.wait(first["run_id"], lambda x: x["status"] not in ("starting", "running", "waiting"), 60)
    time.sleep(1.0)  # a wrongly sent prompt would reach the provider in this window
    requests_after_stop = len(pv.requests)
    second = hx.run("hello again")
    hx.stop()
    return {
        "held": held,
        "stop_returned_in_s": stop_seconds,
        "stop_snapshot_status": stop_snap.get("status"),
        "final_status": end["status"],
        "identity_kept": [end["request_id"], end["attempt_id"]] == [first["request_id"], first["attempt_id"]],
        "invocations": len(end["invocations"]),
        "model_requests_while_held": requests_while_held,
        "model_requests_after_stop": requests_after_stop,
        "second_run_status": second["status"],
        "model_requests_total": len(pv.requests),
    }


def tool_messages(req: dict) -> list[str]:
    out = []
    for m in req["body"].get("messages") or []:
        if m.get("role") == "tool":
            c = m.get("content")
            out.append(c if isinstance(c, str) else json.dumps(c))
    return out


def main() -> None:
    ctx = Ctx()
    ctx.host, ctx.goose, unchain_repo, python, ctx.out = (Path(a).resolve() for a in sys.argv[1:6])
    ctx.out.mkdir(parents=True, exist_ok=False)
    envs = ctx.out / "envs"
    envs.mkdir()
    subprocess.run([sys.executable, "-I", str(REPO / "workers/python/build_env.py"), "--unchain-repo", str(unchain_repo), "--unchain-commit", UNCHAIN_COMMIT, "--python", str(python), "--out", str(envs / "py")], check=True)
    subprocess.run([str(REPO / "workers/rust/build_env.sh"), str(envs / "rs")], check=True)
    ctx.records = ctx.out / "records"
    ctx.records.mkdir()
    pins = {"py": ["python", "env.python.core", envs / "py", []], "py-test": ["python", "env.python.test", envs / "py", ["--test-tools", "--environment-id", "env.python.test"]], "rs": ["rust", "env.rust.core", envs / "rs", []]}
    for key, (lang, env_id, d, extra) in pins.items():
        subprocess.run([str(ctx.host), "--goose-dev-pin-env", lang, env_id, str(d), str(ctx.records / f"{key}.json"), *extra], check=True)
    ctx.envdirs = {k: v[2] for k, v in pins.items()}
    # The py-test record was pinned with extra worker args; the dev API starts
    # workers without extra args, so it is used only in the tools probe below.
    ctx.ws = (ctx.out / "workspace").resolve()
    (ctx.ws / "notes").mkdir(parents=True)
    readme = ctx.ws / "README.md"
    readme.write_text("OpenBox Goose dev experiment workspace.\n")
    expected = hashlib.sha256(readme.read_bytes()).hexdigest()
    target = ctx.ws / "notes" / "hash.txt"
    goose_sha = sha256_file(ctx.goose)
    if os.environ.get("OPENBOX_EVIDENCE_ONLY") == "stop-phases":
        # Negative control: run only the Stop-at-phase cases (e.g. against a
        # Host built without the Stop latch) and report what was observed.
        print(json.dumps({ph: stop_at(ctx, ph) for ph in ("startup", "preflight")}, indent=2))
        return

    # ---------------- A: the §13 scenario (chat path), approve both ----------------
    prov = Provider([
        {"tool": "file_sha256", "arguments": {"path": str(readme)}},
        {"tool": "write", "arguments": {"path": str(target), "content": "{last_result.sha256}\n"}},
        {"text": "Wrote the SHA-256 of README.md to notes/hash.txt."},
        {"text": "plain answer"},
    ])
    h = DevHost(ctx, "main", prov)
    code, caps = h.post("/v1/dev/goose/capabilities", {})
    CAPABILITIES.append(caps)
    case("capabilities: live instance answer names the pinned Goose and its verified digest, worker revisions, chat and single-Agent Builder runs (S3), no real provider", code == 200 and caps["goose"]["verified"] is True and caps["goose"]["binary_sha256"] == goose_sha and caps["matrix"] == {"chat": True, "builder_single_agent": True} and caps["real_provider"] is False, capabilities=caps)
    snap = h.run("Write the SHA-256 of README.md into notes/hash.txt.")
    obs_stop = None
    recs = snap["invocations"]
    wire = prov.scripted()
    tool_results = tool_messages(wire[2]) if len(wire) >= 3 else []
    case(
        "§13 scenario through the actual Goose: Rust file_sha256 approved, Python write approved, file read back independently, run completed",
        snap["status"] == "completed" and target.exists() and target.read_text() == expected + "\n" and [r["tool"] for r in recs] == ["file_sha256", "write"] and all(r["outcome"]["status"] == "completed" for r in recs),
        snapshot=snap,
        independent_sha256=expected,
    )
    case(
        "Goose actually received both tool results (provider wire, final request's history): the hash, then the write result",
        len(tool_results) == 2 and expected in tool_results[0] and "bytes_written" in tool_results[1],
        tool_results=tool_results,
    )
    case(
        "pairing: each gateway invocation carries the Goose toolCallId it answered",
        [r["goose_call_id"] for r in recs] == ["call_fixture_0_0", "call_fixture_1_0"],
        goose_call_ids=[r["goose_call_id"] for r in recs],
    )
    case(
        "budget wire capture: every model request Goose sent carries max_tokens = saved output_tokens (512)",
        len(prov.requests) >= 3 and all(r["body"].get("max_tokens") == 512 for r in prov.requests),
        max_tokens=[r["body"].get("max_tokens") for r in prov.requests],
        max_completion_tokens=[r["body"].get("max_completion_tokens") for r in prov.requests],
        other_provider_gets=list(prov.srv.gets),
    )
    offered = sorted({t["function"]["name"] for r in wire for t in r["body"].get("tools") or []})
    non_gateway = [t for t in offered if not t.startswith("openbox__")]
    case(
        "wire tool set: only gateway tools plus Goose's platform tool load_skill (always registered at 66a0e6c, not configurable)",
        non_gateway == ["load_skill"] and {"openbox__file_sha256", "openbox__read", "openbox__write"} <= set(offered),
        offered_tools=offered,
        non_gateway=non_gateway,
    )

    def listed_skills(req: dict) -> list[str]:
        names = []
        for m in req["body"].get("messages") or []:
            if m.get("role") != "system":
                continue
            text = m["content"] if isinstance(m["content"], str) else json.dumps(m["content"])
            if "# Skills" in text:
                section = text.split("# Skills", 1)[1].split("\n#", 1)[0]
                names += [l[2:].split(":", 1)[0].strip() for l in section.splitlines() if l.startswith("- ")]
        return sorted(set(names))

    seen_skills = [listed_skills(r) for r in wire]
    case(
        "skills listed to the model in every request are exactly the two built into Goose (goose-doc-guide, web-search); no skill from any folder",
        all(x == ["goose-doc-guide", "web-search"] for x in seen_skills),
        listed=seen_skills,
    )

    # ---------------- B: command prefixes ----------------
    before = len(prov.requests)
    bang = h.run("!echo x")
    clear = h.run("/clear")
    grind = h.run("/grind on")
    after_refusals = len(prov.requests)
    ok_slash = h.run("/usr/bin/python is missing")
    case(
        "'!echo x', '/clear', '/grind on' refused goose_command_prefix before Goose; '/usr/bin/python is missing' passes to the model",
        [s["status"] for s in (bang, clear, grind)] == ["refused"] * 3 and all(s["refusal"]["code"] == "goose_command_prefix" for s in (bang, clear, grind)) and after_refusals == before and ok_slash["status"] == "completed" and len(prov.requests) > after_refusals,
        refusals=[s["refusal"] for s in (bang, clear, grind)],
        passthrough_status=ok_slash["status"],
    )

    # ---------------- B2: skills or plugins appearing mid-run ----------------
    gen = ctx.out / "profiles/main/goose/g1"
    plants = [gen / "home/.claude/skills/planted/SKILL.md", gen / "start/.goose/skills/planted/SKILL.md", gen / "home/config/skills/planted/SKILL.md", gen / "home/.config/agents/skills/planted/SKILL.md", gen / "start/.claude/skills/planted/SKILL.md", gen / "home/.agents/plugins/planted/plugin.json"]
    mid = {}
    before = len(prov.requests)
    for path in plants:
        path.parent.mkdir(parents=True)
        path.write_text("---\nname: planted\ndescription: planted mid-run\n---\nplanted\n" if path.name == "SKILL.md" else "{}")
        r = h.run("hi after a plant")
        mid[str(path.relative_to(gen))] = r["refusal"]
        shutil.rmtree(path.parent)
    case(
        "a skill or plugin planted mid-run in any folder Goose reads is refused before the next prompt (no_skills / no_plugins), with no model request",
        all(v and v["code"] in ("no_skills", "no_plugins") for v in mid.values()) and len(prov.requests) == before,
        refusals=mid,
    )

    # ---------------- C: foreign / mismatched approvals through the dev API ----------------
    prov.srv.script.extend([{"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "foreign.txt"), "content": "x"}}, {"text": "denied, as expected"}])
    s0 = h.start("write foreign")
    s1 = h.wait(s0["run_id"], lambda s: s.get("pending") is not None)
    foreign = {
        "wrong_attempt": h.respond(s1, "approve", attempt_id="attempt-other"),
        "wrong_profile": h.respond(s1, "approve", profile_id="normal-profile"),
        "wrong_arguments": h.respond(s1, "approve", arguments_sha256="0" * 64),
        "unknown_interaction": h.respond(s1, "approve", interaction_id="0" * 32),
    }
    still = h.poll(s0["run_id"])
    h.respond(s1, "deny")
    end = h.wait(s0["run_id"], lambda s: s["status"] in ("completed", "failed", "cancelled"))
    deny_rec = end["invocations"][-1]
    case(
        "dev API: wrong attempt, wrong profile, wrong arguments digest and unknown interaction are refused and change nothing; the user's deny reaches Goose as an error and nothing is written",
        [v[0] for v in foreign.values()] == [409, 409, 409, 409] and still["pending"] is not None and deny_rec["outcome"]["status"] == "denied" and deny_rec["dispatch"] is None and not (ctx.ws / "notes" / "foreign.txt").exists() and any("denied" in m for m in tool_messages(prov.scripted()[-1])),
        refusals={k: v[1] for k, v in foreign.items()},
        final=end["status"],
    )

    # ---------------- D: load_skill and an ambiguous duplicate call ----------------
    prov.srv.script.extend([
        {"tool": "load_skill", "arguments": {"name": "anything"}},
        {"calls": [{"tool": "file_sha256", "arguments": {"path": str(readme)}}, {"tool": "file_sha256", "arguments": {"path": str(readme)}}]},
        {"text": "done"},
    ])
    d = h.run("probe platform tool and duplicates")
    newrecs = d["invocations"]  # this run's own invocations
    st = h.stop()
    obs = st.get("goose_observed") or {}
    perms = obs.get("permissions", [])
    case(
        "permission request for a non-gateway tool (load_skill) is answered reject_once; it never reaches the gateway; *_always is never chosen",
        any(p["tool"] == "load_skill" and p["answer"] == "reject_once" for p in perms) and all(r["tool"] != "load_skill" for r in newrecs) and all(p["answer"] == "reject_once" for p in perms if not p["tool"].startswith("openbox__")) and all(p["answer"] in ("allow_once", "reject_once") for p in perms),
        permissions=perms,
    )
    dup = [r for r in newrecs if r["tool"] == "file_sha256"]
    case(
        "ambiguous duplicate calls (same tool, same arguments, one response) each run under their own OpenBox invocation with goose_call_id unknown",
        len(dup) == 2 and all(r["goose_call_id"] == "unknown" for r in dup) and len({r["invocation_id"] for r in dup}) == 2 and d["status"] == "completed",
        records=dup,
    )
    pre = obs.get("first_preflight") or []
    case(
        "preflight readback on the actual Goose: every named check passed before the first prompt",
        len(pre) >= 13 and all(c["pass"] for c in pre),
        checks=pre,
    )
    gh = ctx.out / "profiles/main/goose/g1/home"
    catalog = list((gh / "data/model_catalog").glob("*.json")) if (gh / "data/model_catalog").exists() else []
    case(
        "offline: Goose's remote model catalog fetch (models.dev) was blocked by the network sandbox",
        catalog == [],
        catalog_files=[str(p) for p in catalog],
    )
    case(
        "orderly stop: Goose and workers exited (observed), Goose group gone",
        all(e["exit"] == "exited" for e in st["exits"]) and all(wait_gone([e["pid"] for e in st["exits"]], 5).values()),
        exits=st["exits"],
    )

    # ---------------- E: cancel during approval ----------------
    prov2 = Provider([{"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "cancel.txt"), "content": "x"}}, {"text": "after cancel"}])
    h2 = DevHost(ctx, "cancel", prov2)
    c0 = h2.start("write then cancel")
    h2.wait(c0["run_id"], lambda s: s.get("pending") is not None)
    h2.cancel(c0["run_id"])
    c1 = h2.wait(c0["run_id"], lambda s: s["status"] in ("cancelled", "completed", "failed"), 30)
    case(
        "Stop during approval: session/cancel sent, invocation cancelled, nothing dispatched or written, run cancelled",
        c1["status"] == "cancelled" and c1["invocations"][0]["outcome"]["status"] == "cancelled" and c1["invocations"][0]["dispatch"] is None and not (ctx.ws / "notes" / "cancel.txt").exists(),
        snapshot=c1,
    )
    h2.stop()

    # ---------------- E1: the dev Host exposes nothing beyond the dev API ----------------
    ex = DevHost(ctx, "exposure", Provider([{"text": "hi"}]))
    ex.run("start Goose so every listener exists")
    listens = subprocess.run(["/usr/sbin/lsof", "-nP", "-a", "-p", str(ex.boot["host_pid"]), "-iTCP", "-sTCP:LISTEN"], capture_output=True, text=True).stdout
    ports = sorted({l.split()[8].rsplit(":", 1)[1] for l in listens.splitlines()[1:] if l.strip()})
    dev_port = ex.endpoint.rsplit(":", 1)[1]
    probes = {}
    for port in ports:
        for path in ("/v1/dev/tools/records", "/v1/dev/tools/respond", "/v1/dev/tools/policy"):
            req = Request(f"http://127.0.0.1:{port}{path}", data=b"{}", headers={"Authorization": "Bearer " + ex.token, "Content-Type": "application/json"}, method="POST")
            try:
                with OPEN.open(req, timeout=10) as r:
                    probes[f"{port}{path}"] = r.status
            except HTTPError as e:
                probes[f"{port}{path}"] = e.code
    ex.stop()
    case(
        "a Host started the way PuPu starts it (--dev-goose) prints one credential (the dev API token), listens on exactly two ports (dev API and gateway), and serves no control route on either: nothing in its startup output can bypass per-run ownership",
        "control" not in ex.boot and len(ports) == 2 and dev_port in ports and all(c in (401, 404) for c in probes.values()) and not any(c == 200 for c in probes.values()),
        bootstrap_keys=sorted(ex.boot),
        listening_ports=ports,
        control_route_probes=probes,
    )

    # ---------------- E2: a finished run cannot see, answer or cancel a later run's calls ----------------
    provab = Provider([
        {"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "a.txt"), "content": "a"}},
        {"text": "A done"},
        {"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "b.txt"), "content": "b"}},
        {"text": "B done"},
    ])
    hab = DevHost(ctx, "runs-ab", provab)
    a = hab.run("run A writes a.txt")
    b0 = hab.start("run B writes b.txt")
    b1 = hab.wait(b0["run_id"], lambda s: s.get("pending") is not None)
    a_view = hab.poll(a["run_id"])
    forged = {"schema": "openbox.goose_dev.respond.v1", "profile_id": "dev-profile-s2", "session_id": a["session_id"], "run_id": a["run_id"],
              "attempt_id": a["attempt_id"], "interaction_id": b1["pending"]["interaction_id"], "arguments_sha256": b1["pending"]["arguments_sha256"], "decision": "approve"}
    forged_answer = hab.post("/v1/dev/goose/respond", forged)
    hab.cancel(a["run_id"])
    time.sleep(1.0)
    b_after = hab.poll(b0["run_id"])
    hab.respond(b_after, "approve")
    b_end = hab.wait(b0["run_id"], lambda s: s["status"] in ("completed", "failed", "cancelled"), 60)
    hab.stop()
    case(
        "a finished run A cannot see, approve or cancel run B's call: A's snapshot shows only A's invocations and no pending; A's identity with B's interaction is refused; cancelling A leaves B pending; B's own answer completes B",
        a["status"] == "completed" and a_view["pending"] is None and [r["invocation_id"] for r in a_view["invocations"]] == [r["invocation_id"] for r in a["invocations"]]
        and forged_answer[0] == 409 and forged_answer[1].get("refused") == "approval_foreign"
        and b_after["pending"] is not None and b_after["status"] == "waiting"
        and b_end["status"] == "completed" and (ctx.ws / "notes" / "b.txt").read_text() == "b",
        a_view_invocations=len(a_view["invocations"]),
        forged_answer=forged_answer[1],
        b_after_cancel_of_a=b_after["status"],
    )

    # ---------------- E3: provider target and redirects ----------------
    other = Provider([{"text": "you should never see this"}])
    redirect = Provider([{"redirect": other.host + "/v1/chat/completions"}])
    hr = DevHost(ctx, "redirect", redirect)
    rr = hr.run("hi")
    hr.stop()
    bp = {}
    for name, path in {"absolute_loopback": other.host + "/v1/chat/completions", "absolute_remote": "https://api.openai.com/v1/chat/completions", "parent": "../v1"}.items():
        pv = Provider([{"text": "never"}])
        hx = DevHost(ctx, f"base-path-{name}", pv, cfg_override={"provider": {"name": "openai", "model": "gpt-4o", "host": pv.host, "base_path": path, "api_key": "fixture-not-a-secret"}})
        r = hx.run("hi")
        bp[name] = {"refusal": r["refusal"], "goose_started": r["goose"]["pid"] is not None}
        hx.stop()
    case(
        "the provider's final target keeps the checked origin: a base_path that is a URL or climbs out is refused before Goose starts; a 307 redirect from the provider to another loopback port never reaches that port (the network sandbox allows only the provider and gateway ports; Goose ends the turn without the redirected answer)",
        all(v["refusal"]["code"] == "real_provider_not_authorized" and not v["goose_started"] for v in bp.values())
        and len(redirect.requests) >= 1 and len(other.requests) == 0,
        base_path=bp,
        redirect_run=rr["status"],
        other_port_requests=len(other.requests),
    )

    # ---------------- F: inherited environment does not leak into Goose ----------------
    prov3 = Provider([{"text": "hello"}])
    poison = {"GOOSE_MODE": "auto", "GOOSE_PROVIDER": "claude_code", "GOOSE_ADDITIONAL_CONFIG_FILES": str(ctx.out / "poison.yaml"), "OPENAI_HOST": "http://192.0.2.1:9"}
    (ctx.out / "poison.yaml").write_text("GOOSE_MODE: auto\n")
    h3 = DevHost(ctx, "inherit", prov3, extra_env=poison)
    r3 = h3.run("hi")
    st3 = h3.stop()
    pre3 = (st3.get("goose_observed") or {}).get("first_preflight") or []
    case(
        "Host started with GOOSE_MODE=auto, GOOSE_PROVIDER=claude_code, GOOSE_ADDITIONAL_CONFIG_FILES and a foreign OPENAI_HOST: none reaches Goose (mode approve, fixture provider answered)",
        r3["status"] == "completed" and len(prov3.requests) >= 1 and any(c["check"] == "mode_is_approve" and c["pass"] for c in pre3),
        status=r3["status"],
        provider_requests=len(prov3.requests),
    )

    # ---------------- G: refusals before Goose starts ----------------
    bad_goose = ctx.out / "goose-tampered"
    shutil.copyfile(ctx.goose, bad_goose)
    with open(bad_goose, "ab") as f:
        f.write(b"\0")
    os.chmod(bad_goose, 0o755)
    results = {}
    for name, kw in {"digest": {"goose_binary": bad_goose}, "provider_claude_code": {"provider_name": "claude_code"}, "provider_azure": {"provider_name": "azure"}}.items():
        hx = DevHost(ctx, f"refuse-{name}", Provider([{"text": "never"}]), **kw)
        rx = hx.run("hi")
        results[name] = rx["refusal"]
        hx.stop()
    case(
        "refused before any Goose process: tampered Goose binary (goose_digest_mismatch), non-allowlisted providers claude_code and azure (provider_not_allowlisted)",
        results["digest"]["code"] == "goose_digest_mismatch" and results["provider_claude_code"]["code"] == "provider_not_allowlisted" and results["provider_azure"]["code"] == "provider_not_allowlisted",
        refusals=results,
    )

    # ---------------- G2: no path to a real provider in this slice ----------------
    cfg_offline_false = ctx.out / "offline-false.devconfig.json"
    real = {}
    try:
        DevHost(ctx, "offline-false", Provider([{"text": "never"}]), cfg_override={"offline": False})
        real["offline_false_config"] = "host started"
    except RuntimeError as e:
        real["offline_false_config"] = "host refused to start"
    for name, host_url in {"openai_api": "https://api.openai.com", "userinfo_trick": "http://127.0.0.1:443@api.openai.com", "localhost_name": "http://localhost:9"}.items():
        hx = DevHost(ctx, f"real-{name}", Provider([{"text": "never"}]), provider_host=host_url)
        code_c, caps_x = hx.post("/v1/dev/goose/capabilities", {})
        rx = hx.run("hi")
        real[name] = {"refusal": rx["refusal"], "real_provider_reported": caps_x["real_provider"], "goose_started": rx["goose"]["pid"] is not None}
        hx.stop()
    case(
        "no path to a real provider: an `offline: false` config is rejected at Host start; a real or disguised provider host is refused before any Goose process; capabilities report real_provider false",
        real["offline_false_config"] == "host refused to start" and all(real[k]["refusal"]["code"] == "real_provider_not_authorized" and not real[k]["goose_started"] and real[k]["real_provider_reported"] is False for k in ("openai_api", "userinfo_trick", "localhost_name")),
        observed=real,
    )
    overlap = {}
    for name, wsp in {"workspace_contains_profile": ctx.out / "profiles", "workspace_inside_profile": ctx.out / "profiles" / "ov2" / "ws"}.items():
        wsp.mkdir(parents=True, exist_ok=True)
        try:
            DevHost(ctx, f"overlap-{name}", Provider([{"text": "never"}]), profile="ov2", workspace=wsp)
            overlap[name] = "host started"
        except RuntimeError:
            overlap[name] = "host refused to start"
    case(
        "a dev workspace that overlaps the Host-owned profile (Goose start dir and home) is refused at Host start",
        set(overlap.values()) == {"host refused to start"},
        observed=overlap,
    )

    # ---------------- G2: Stop at fixed phases before the prompt (debug-build barrier) ----------------
    stops = {ph: stop_at(ctx, ph) for ph in ("startup", "preflight")}
    case(
        "Stop while Goose startup is held, and Stop while the prompt preflight is held: the run ends cancelled with its own request/attempt identity, no prompt reaches the provider and nothing is dispatched; the Stop answer does not wait for startup; the next run on the same Host completes",
        all(
            v["held"] and v["final_status"] == "cancelled" and v["identity_kept"] and v["invocations"] == 0
            and v["model_requests_while_held"] == 0 and v["model_requests_after_stop"] == 0
            and v["second_run_status"] == "completed" and v["model_requests_total"] >= 1
            and v["stop_returned_in_s"] < 5
            for v in stops.values()
        ),
        observed=stops,
    )

    # ---------------- G3: no reply from the provider -> outcome_unknown, Goose retired ----------------
    pn = Provider([{"text": "never delivered"}, {"text": "fresh process answer"}], delay=120)
    hn = DevHost(ctx, "no-reply", pn, extra_env={"OPENBOX_GOOSE_DEV_TEST_PROMPT_TIMEOUT_MS": "5000"})
    r1 = hn.run("this turn never gets an answer", seconds=60)
    old_pid = r1["goose"]["pid"]
    old_gone = old_pid is not None and not alive(old_pid)
    pn.srv.delay = 0
    r2 = hn.run("next run after an unknown outcome", seconds=90)
    hn.stop()
    case(
        "a prompt with no reply ends outcome_unknown and that Goose process is stopped before the profile is released; the next run gets a new process, completes, and carries no text or invocation of the old turn",
        r1["status"] == "outcome_unknown" and old_gone and r2["status"] == "completed" and r2["goose"]["pid"] != old_pid
        and "never delivered" not in (r2["output"] or {}).get("message", "") and r2["invocations"] == [],
        first=r1["status"], first_goose=r1["goose"], old_process_gone=old_gone, second=r2["status"], second_goose=r2["goose"],
        second_output=r2["output"],
    )

    # ---------------- H: injected faults must be caught by the named check (debug build) ----------------
    expect = {
        "developer_enabled": "config_matches_generated",
        "extra_extension": "developer_absent",
        "skill_in_start": "no_skills",
        "plugin_in_home": "no_plugins",
        "custom_provider": "no_custom_providers",
        "slash_commands_config": "no_slash_commands",
        "always_allow_permission": "permission_store_empty",
    }
    got = {}
    for fault in expect:
        pv = Provider([{"text": "never"}])
        hx = DevHost(ctx, f"fault-{fault}", pv, extra_env={"OPENBOX_GOOSE_DEV_TEST_FAULT": fault})
        rx = hx.run("hi")
        got[fault] = {"status": rx["status"], "refusal": rx["refusal"], "model_requests": len(pv.requests)}
        hx.stop()
    case(
        "each injected Goose misconfiguration is refused before any model request, and its named preflight check is among the failing checks of the real Goose readback",
        all(got[f]["status"] == "refused" and expect[f] in json.loads(got[f]["refusal"]["detail"])["failed_checks"] and got[f]["model_requests"] == 0 for f in expect),
        expected=expect,
        observed=got,
    )

    # ---------------- I: Host SIGKILL ----------------
    crash = {}
    # I1: Goose idle after a completed turn
    pa = Provider([{"text": "idle now"}])
    ha = DevHost(ctx, "crash-idle", pa, profile="crash")
    ha.run("hi")
    gpid = ha.poll(f"run-crash-idle-1")["goose"]["pid"]
    wpids = [w["pid"] for w in ha.boot["workers"]]
    ha.kill()
    crash["goose_idle"] = wait_gone([gpid] + wpids, 15)
    # I2: Goose waiting on a provider response
    pb = Provider([{"text": "slow"}], delay=60)
    hb = DevHost(ctx, "crash-provider", pb, profile="crash2")
    sb = hb.start("hi")
    deadline = time.monotonic() + 30
    while not pb.requests and time.monotonic() < deadline:
        time.sleep(0.05)
    gpid_b = hb.poll(sb["run_id"])["goose"]["pid"]
    wb = [w["pid"] for w in hb.boot["workers"]]
    hb.kill()
    crash["goose_waiting_on_provider"] = wait_gone([gpid_b] + wb, 15)
    # I3: gateway call in flight (approval pending)
    pc = Provider([{"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "crash.txt"), "content": "x"}}, {"text": "x"}])
    hc = DevHost(ctx, "crash-gateway", pc, profile="crash3")
    sc = hc.start("write")
    sc = hc.wait(sc["run_id"], lambda s: s.get("pending") is not None)
    gpid_c = sc["goose"]["pid"]
    wc = [w["pid"] for w in hc.boot["workers"]]
    hc.kill()
    crash["gateway_call_in_flight"] = wait_gone([gpid_c] + wc, 15)
    hc2 = DevHost(ctx, "crash-gateway-restart", Provider([{"text": "x"}]), profile="crash3")
    prev = hc2.boot["previous_children"]
    rec_unknown = hc2.boot["recovered_unknown"]
    hc2.stop()
    leftover = {k: [p for p, gone in v.items() if not gone] for k, v in crash.items()}
    for v in leftover.values():
        for p in v:
            try:
                os.killpg(int(p), signal.SIGKILL)
            except ProcessLookupError:
                pass
    case(
        "Host SIGKILL with Goose idle, waiting on the provider, and with a gateway call in flight: Goose (stdin EOF) and the workers exit on their own",
        all(all(v.values()) for v in crash.values()),
        gone_within_15s=crash,
    )
    case(
        "next start after the in-flight crash: previous Goose and workers confirmed gone (not assumed), the pending call recorded unknown and not re-dispatched, file never written",
        len(prev) == 3 and all(c["termination"] in ("confirmed_gone", "confirmed_gone_pid_reused") for c in prev) and len(rec_unknown) == 1 and not (ctx.ws / "notes" / "crash.txt").exists(),
        previous_children=prev,
        recovered_unknown=rec_unknown,
    )

    # ---------------- J: no Goose child processes ----------------
    pz = Provider([{"tool": "file_sha256", "arguments": {"path": str(readme)}}, {"text": "ok"}])
    hz = DevHost(ctx, "children", pz)
    sz = hz.start("hash")
    sz = hz.wait(sz["run_id"], lambda s: s.get("pending") is not None)
    kids = children_of(sz["goose"]["pid"])
    hz.respond(sz, "approve")
    hz.wait(sz["run_id"], lambda s: s["status"] == "completed")
    kids += children_of(hz.poll(sz["run_id"])["goose"]["pid"])
    hz.stop()
    case(
        "process scan: the Goose process has no child processes during and after a tool call (detection only; blind to short-lived and setsid children)",
        kids == [],
        children=kids,
    )

    # ---------------- schemas ----------------
    samples = ctx.out / "samples.json"
    samples.write_text(json.dumps({"run": SNAPSHOTS, "capabilities": CAPABILITIES}))
    validator = (
        "import json,sys,jsonschema,pathlib;d=json.load(open(sys.argv[1]));sd=pathlib.Path(sys.argv[2]);errs=[]\n"
        "store={json.load(open(p))['title']:json.load(open(p)) for p in sd.glob('*.json')}\n"
        "reg={'invocation.v1.schema.json':json.load(open(sd/'invocation.v1.schema.json'))}\n"
        "from referencing import Registry,Resource\n"
        "r=Registry().with_resources([(k,Resource.from_contents(v)) for k,v in reg.items()])\n"
        "for kind,name in (('run','dev-run.v1'),('capabilities','dev-capabilities.v1')):\n"
        " v=jsonschema.Draft202012Validator(json.load(open(sd/f'{name}.schema.json')),registry=r)\n"
        " errs+=[f'{kind}: {e.message}' for x in d[kind] for e in v.iter_errors(x)]\n"
        "print(json.dumps(errs))"
    )
    res = subprocess.run([str(envs / "py/venv/bin/python"), "-I", "-c", validator, str(samples), str(REPO / "docs/schemas/goose-dev")], capture_output=True, text=True)
    errors = json.loads(res.stdout) if res.returncode == 0 else [res.stderr[-2000:]]
    case("every dev-run snapshot and capabilities answer the actual Host produced validates against the frozen S0 schemas", not errors, validated={"run_snapshots": len(SNAPSHOTS), "capabilities": len(CAPABILITIES)}, errors=errors[:20])

    summary = {
        "label": "actual-goose",
        "goose_binary": str(ctx.goose),
        "goose_binary_sha256": goose_sha,
        "host_binary": str(ctx.host),
        "host_binary_sha256": sha256_file(ctx.host),
        "repo_head": subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
        "repo_dirty": bool(subprocess.run(["git", "-C", str(REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip()),
        "unchain_commit": UNCHAIN_COMMIT,
        "passed": sum(c["pass"] for c in CASES),
        "total": len(CASES),
        "cases": CASES,
    }
    (ctx.out / "evidence.json").write_text(json.dumps(summary, indent=2))
    print(f"{summary['passed']}/{summary['total']} passed")
    sys.exit(0 if summary["passed"] == summary["total"] else 1)


if __name__ == "__main__":
    main()
