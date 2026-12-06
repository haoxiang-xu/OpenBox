"""#522 S3 evidence: Builder single-Agent runs on the actual Goose through the dev Host API.

Label: actual-goose. Offline: loopback fixture provider, Goose network-sandboxed, no model
or credential. The Builder documents are the ones PuPu's own code produced and its store
saved (apps/openbox-host/src/goose_dev/fixtures/pupu_builder_store.json, provenance inside;
regenerate with apps/openbox-host/tests/pupu_builder/generate_fixture.py). The engine binding
record follows the frozen `pupu.goose_dev.engine_binding.v1` shape; PuPu writing it is S4.

Usage: python3 -I apps/openbox-host/tests/goose_dev_builder_actual.py \
         <openbox-host> <goose binary> <unchain repo> <python3.12> <out dir>
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
_s = importlib.util.spec_from_file_location("s2", REPO / "apps/openbox-host/tests/goose_dev_goose_actual.py")
s2 = importlib.util.module_from_spec(_s)
_s.loader.exec_module(s2)
CASES = s2.CASES  # shared collector
case = s2.case
FIXTURE = json.loads((REPO / "apps/openbox-host/src/goose_dev/fixtures/pupu_builder_store.json").read_text())
GOOSE_SHA = "87dce2da28a0bfc5f3bba51c41469c57d2cecddc1f61da4b924ed7fceb281732"


def variant(name: str) -> tuple[dict, str]:
    r = FIXTURE["results"][name]
    return r["document"], r["draft_digest"]


def binding_for(doc: dict, digest: str, **override) -> dict:
    b = {"schema": "pupu.goose_dev.engine_binding.v1", "resource_id": doc["id"], "draft_digest": digest, "engine": "goose",
         "goose_artifact": {"version": "1.61.1", "binary_sha256": GOOSE_SHA}, "provider": doc_provider(doc)}
    b.update(override)
    return b


def doc_provider(doc: dict) -> str:
    for n in doc["nodes"]:
        if n["type"] == "agent" and "kernel" in n["config"]:
            return n["config"]["kernel"]["profile"]["provider"]
    return "openai"


def builder_start(h, name: str, inputs: dict, run_id: str | None = None, binding: dict | None = None, doc_override: dict | None = None) -> dict:
    doc, digest = variant(name)
    if doc_override is not None:
        doc = doc_override
    h.n += 1
    run_id = run_id or f"brun-{h.name}-{h.n}"
    body = {"schema": "openbox.goose_dev.start.v1", "profile_id": "dev-profile-s2", "session_id": h.session, "run_id": run_id,
            "request_id": f"req-{run_id}", "workspace_root": str(h.ctx.ws),
            "builder": {"resource_id": doc["id"], "edit_token": "edit-1", "definition_digest": digest, "document": doc,
                        "engine_binding": binding if binding is not None else binding_for(doc, digest), "inputs": inputs}}
    code, snap = h.post("/v1/dev/goose/start", body)
    assert code == 200, (code, snap)
    return snap


def builder_run(h, name, inputs, decide=lambda p: "approve", seconds=90, **kw) -> dict:
    snap = builder_start(h, name, inputs, **kw)
    run_id, answered = snap["run_id"], set()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        snap = h.poll(run_id)
        if snap["status"] in ("completed", "failed", "cancelled", "refused", "outcome_unknown"):
            return snap
        p = snap.get("pending")
        if p and p["interaction_id"] not in answered:
            answered.add(p["interaction_id"])
            h.respond(snap, decide(p))
        time.sleep(0.1)
    raise RuntimeError(f"builder run did not finish: {snap}")


def system_text(req: dict) -> str:
    return "\n".join(m["content"] if isinstance(m["content"], str) else json.dumps(m["content"]) for m in req["body"].get("messages") or [] if m.get("role") == "system")


def user_texts(req: dict) -> list[str]:
    out = []
    for m in req["body"].get("messages") or []:
        if m.get("role") == "user":
            c = m["content"]
            out.append(c if isinstance(c, str) else "".join(p.get("text", "") for p in c if isinstance(p, dict)))
    return out


def main() -> None:
    ctx = s2.Ctx()
    ctx.host, ctx.goose, unchain_repo, python, ctx.out = (Path(a).resolve() for a in sys.argv[1:6])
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
    target = ctx.ws / "notes" / "copy.txt"
    task = f"Read {readme} and write the word copied into {target}."
    case(
        "fixture provenance: every Builder document was produced by PuPu dev ddfebe31's own modules and saved by its store with Unchain 4566816",
        FIXTURE["provenance"]["pupu_commit"] == "ddfebe312e6b32d9ca89adefccd14372e8375331" and not FIXTURE["provenance"]["pupu_dirty"] and FIXTURE["provenance"]["unchain_commit"] == "4566816ec53aebcccf045d77ec347d8f397691e3" and all(r["saved"] for r in FIXTURE["results"].values()),
        provenance=FIXTURE["provenance"],
        pupu_preflight={k: v.get("preflight", {}).get("ok") for k, v in FIXTURE["results"].items()},
    )

    # ---------------- A: a Builder Agent (PuPu toolkit `core`: read, write) ----------------
    prov = s2.Provider([
        {"tool": "read", "arguments": {"path": str(readme)}},
        {"tool": "write", "arguments": {"path": str(target), "content": "copied\n"}},
        {"text": "Done: notes/copy.txt is written."},
        {"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "denied.txt"), "content": "x"}},
        {"text": "The write was denied, so nothing was written."},
    ])
    # This Host's chat budgets equal the saved Builder budgets (512 output
    # tokens, 1047576 context), so chat and Builder runs may share its Goose
    # process; mismatched budgets are refused (case "Builder first, then chat").
    copy_kernel = next(n for n in variant("copy")[0]["nodes"] if n["type"] == "agent")["config"]["kernel"]
    h = s2.DevHost(ctx, "builder", prov, cfg_override={"max_tokens": copy_kernel["output_tokens"], "context_limit": copy_kernel["profile"]["context_window"]})
    code, caps = h.post("/v1/dev/goose/capabilities", {})
    snap = builder_run(h, "copy", {"text": task})
    wire = prov.scripted()
    recs = snap["invocations"]
    case(
        "Builder Agent (PuPu-produced document, toolkit core) runs on the actual Goose: read approved, write approved, file read back independently, Goose received the read result, completed, End output is Goose's final message",
        caps["matrix"]["builder_single_agent"] is True and snap["status"] == "completed" and target.read_text() == "copied\n" and [r["tool"] for r in recs] == ["read", "write"] and any("OpenBox Goose dev experiment workspace." in m for m in s2.tool_messages(wire[1])) and snap["output"] == {"message": "Done: notes/copy.txt is written."} and snap["projection_sha256"],
        snapshot=snap,
    )
    doc, _ = variant("copy")
    kernel = next(n for n in doc["nodes"] if n["type"] == "agent")["config"]["kernel"]
    rendered = kernel["prompt"].replace("{{#input.text#}}", task)
    case(
        "projection semantics on the wire: system prompt carries the kernel prompt with {{#input.text#}} substituted; the task message starts with the canonical JSON of the inputs (as Unchain's kernel runtime sends it; Goose appends its own <turn-context> block); model and max_tokens come from the saved kernel",
        all(rendered in system_text(r) for r in wire) and any(u.startswith(json.dumps({"text": task}, sort_keys=True, separators=(",", ":"), ensure_ascii=False)) for u in user_texts(wire[0])) and all(r["body"].get("model") == kernel["profile"]["model"] and r["body"].get("max_tokens") == kernel["output_tokens"] for r in wire),
        system_has_rendered_prompt=[rendered in system_text(r) for r in wire],
        first_user_message=user_texts(wire[0])[:1],
        models=[r["body"].get("model") for r in wire],
        max_tokens=[r["body"].get("max_tokens") for r in wire],
    )
    offered = sorted({t["function"]["name"] for r in wire for t in r["body"].get("tools") or []})
    case(
        "recipe session tool set on the wire: exactly the projection's gateway tools (core/read, core/write) plus Goose's load_skill; the gateway's Rust tool is not offered",
        offered == ["load_skill", "openbox__read", "openbox__write"],
        offered=offered,
    )
    deny = builder_run(h, "copy", {"text": "write a file I will deny"}, decide=lambda p: "deny")
    case(
        "deny on a Builder run: nothing dispatched or written, Goose finishes with its own answer",
        deny["status"] == "completed" and deny["invocations"][-1]["outcome"]["status"] == "denied" and deny["invocations"][-1]["dispatch"] is None and not (ctx.ws / "notes" / "denied.txt").exists(),
        snapshot=deny,
    )

    # ---------------- B: restricted tool set ----------------
    prov.srv.script.extend([{"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "ro.txt"), "content": "x"}}, {"text": "write is not available"}])
    before = len(prov.scripted())
    ro = builder_run(h, "read_only", {"text": "try to write"})
    ro_wire = prov.scripted()[before:]
    ro_tools = sorted({t["function"]["name"] for r in ro_wire for t in r["body"].get("tools") or []})
    case(
        "a Builder Agent whose pool enables only `read` gets only `read` from the gateway (wire tool list), and no write happens",
        ro["status"] == "completed" and ro_tools == ["load_skill", "openbox__read"] and not (ctx.ws / "notes" / "ro.txt").exists() and all(r["tool"] == "read" for r in ro["invocations"]),
        offered=ro_tools,
        snapshot=ro,
    )

    # ---------------- C: template syntax stays literal (S3 review finding 1) ----------------
    evil = "A {{#}} {{ 7*7 }} {% raw %} B"
    prov.srv.script.extend([{"text": "ok"}, {"text": "ok"}])
    before = len(prov.scripted())
    tt = builder_run(h, "template_text", {"text": evil})
    req = prov.scripted()[before]
    sysmsg = system_text(req)
    users = user_texts(req)
    chat_evil = h.run(evil)
    chat_users = user_texts(prov.scripted()[-1])
    case(
        "the review's input `A {{#}} {{ 7*7 }} {% raw %} B` and the saved prompt's `{{ not_a_var }}` / `{% if x %}` reach the model literally (system prompt and task), nothing is evaluated (no 49), the run completes; the same text as chat input also stays literal",
        tt["status"] == "completed" and evil in sysmsg and "{{ not_a_var }}" in sysmsg and "{% if x %}y{% endif %}" in sysmsg and any(evil in u for u in users) and " 49 " not in sysmsg and chat_evil["status"] == "completed" and any(u.startswith(evil) for u in chat_users),
        system_excerpt=sysmsg[sysmsg.find("Literal"):sysmsg.find("Literal") + 220],
        task_message=users[:1],
        chat_message=chat_users[:1],
    )

    # ---------------- D: back to chat in the same generation ----------------
    prov.srv.script.extend([{"text": "chat again"}])
    before = len(prov.scripted())
    chat = h.run("hello after builder runs")
    chat_tools = sorted({t["function"]["name"] for t in prov.scripted()[before]["body"].get("tools") or []})
    st = h.stop()
    case(
        "a chat run after Builder runs (Host chat budgets equal to the Builder's) opens a chat session again with every gateway tool",
        chat["status"] == "completed" and chat_tools == ["load_skill", "openbox__file_sha256", "openbox__read", "openbox__write"],
        offered=chat_tools,
    )
    case(
        "orderly stop after Builder runs: Goose and workers exited (observed)",
        all(e["exit"] == "exited" for e in st["exits"]),
        exits=st["exits"],
    )

    # ---------------- E: every refusal before Goose starts ----------------
    expect = {
        "foreign_toolkit": "tool_unavailable",
        "no_kernel": "kernel_not_upgraded",
        "tool_unavailable": "tool_unavailable",
        "context_required": "context_required",
        "subagent_pool": "subagent_pool_unsupported",
        "hooks_pool": "hooks_pool_unsupported",
        "code_node": "unsupported_node",
        "two_agents": "multiple_agent_nodes",
    }
    pv = s2.Provider([{"text": "never"}])
    hr = s2.DevHost(ctx, "builder-refusals", pv)
    got = {}
    for name, code_ in expect.items():
        inputs = {"text": "x", "context": "c"} if name == "context_required" else {"text": "x"}
        r = builder_run(hr, name, inputs)
        got[name] = r["refusal"]
    doc, digest = variant("copy")
    extra = {
        "attachments": (builder_run(hr, "attachments", {"text": "x", "images": ["a.png"]}), "attachments_unsupported"),
        "stale_binding": (builder_run(hr, "copy", {"text": "x"}, binding=binding_for(doc, "0" * 64)), "engine_binding_stale"),
        "foreign_binding": (builder_run(hr, "copy", {"text": "x"}, binding=binding_for(doc, digest, schema="pupu.other.v1")), "engine_binding_missing"),
        "other_goose_in_binding": (builder_run(hr, "copy", {"text": "x"}, binding=binding_for(doc, digest, goose_artifact={"version": "1.61.1", "binary_sha256": "0" * 64})), "goose_digest_mismatch"),
        "edited_document": (builder_run(hr, "copy", {"text": "x"}, doc_override={**doc, "name": "edited after binding"}), "engine_binding_stale"),
    }
    for k, (r, c) in extra.items():
        got[k] = r["refusal"]
        expect[k] = c
    goose_pid = hr.poll(f"brun-builder-refusals-1")["goose"]["pid"]
    hr.stop()
    case(
        "each Builder refusal code, from PuPu-produced documents through the actual Host, before any Goose process or model request",
        all(got[k] and got[k]["code"] == expect[k] for k in expect) and goose_pid is None and len(pv.requests) == 0,
        expected=expect,
        observed=got,
    )

    # ---------------- F: process-wide budgets (S4: replace the Goose process) ----------------
    def goose_alive(pid):
        try:
            os.kill(pid, 0)
            return True
        except ProcessLookupError:
            return False

    kernel = next(n for n in variant("copy")[0]["nodes"] if n["type"] == "agent")["config"]["kernel"]
    pb = s2.Provider([{"text": "chat first"}, {"text": "builder after chat"}])
    hb = s2.DevHost(ctx, "builder-budget", pb)
    c1 = hb.run("start Goose with the Host's chat budget")
    pid_chat = c1["goose"]["pid"]
    rb = builder_run(hb, "copy", {"text": "Answer with one word."})
    pid_builder = rb["goose"]["pid"]
    chat_gone = not goose_alive(pid_chat)
    builder_req = pb.scripted()[-1]["body"]
    # The earlier chat run keeps its own identity and its own Goose session/process.
    c1_after = hb.poll(c1["run_id"])
    hb.stop()
    chat_identity_kept = (
        [c1_after[k] for k in ("request_id", "attempt_id", "status", "output")] == [c1[k] for k in ("request_id", "attempt_id", "status", "output")]
        and c1_after["goose"]["pid"] == pid_chat and c1_after["goose"]["session_id"] == c1["goose"]["session_id"]
        and c1_after["goose"]["process_state"] == "exited"
    )
    gdirs = sorted(p.name for p in (ctx.out / "profiles/builder-budget/goose").iterdir())
    case(
        "chat, then a Builder run needing other process-wide budgets: the Host stops the chat's Goose process (gone) and runs the Builder on a new one (new Goose session) in its own directory, with the saved model and output tokens on the wire; the earlier chat run still reports its own request/attempt, output and Goose session/process (now exited)",
        c1["status"] == "completed" and rb["status"] == "completed" and pid_builder != pid_chat and chat_gone
        and builder_req.get("model") == kernel["profile"]["model"] and builder_req.get("max_tokens") == kernel["output_tokens"]
        and gdirs == ["g1", "g1-p1"] and chat_identity_kept and rb["goose"]["session_id"] != c1["goose"]["session_id"],
        chat_run_after_replacement=c1_after["goose"], chat_identity_kept=chat_identity_kept,
        chat_pid=pid_chat, builder_pid=pid_builder, chat_process_gone=chat_gone, goose_dirs=gdirs,
        builder_wire={"model": builder_req.get("model"), "max_tokens": builder_req.get("max_tokens")},
    )
    # Builder first, then chat: the chat gets its own process with the Host's budgets.
    pc = s2.Provider([{"text": "builder done"}, {"text": "chat after builder"}])
    hc = s2.DevHost(ctx, "builder-then-chat", pc)
    rb1 = builder_run(hc, "copy", {"text": "Answer with one word."})
    rc = hc.run("chat after a Builder run")
    chat_req = pc.scripted()[-1]["body"]
    hc.stop()
    case(
        "Builder first, then chat: the chat runs on a new Goose process (the Builder's is stopped), with the Host's chat model on the wire, never on the Builder's process",
        rb1["status"] == "completed" and rc["status"] == "completed" and rc["goose"]["pid"] != rb1["goose"]["pid"]
        and chat_req.get("model") == "gpt-4o" and len(pc.scripted()) == 2,
        builder_pid=rb1["goose"]["pid"], chat_pid=rc["goose"]["pid"], chat_wire_model=chat_req.get("model"),
    )

    # ---------------- F1: OpenBox's Rust tool from a Builder Agent (PuPu toolkit openbox.dev) ----------------
    pr = s2.Provider([
        {"tool": "file_sha256", "arguments": {"path": str(readme)}},
        {"text": "hashed"},
    ])
    hr2 = s2.DevHost(ctx, "builder-rust", pr)
    rr = builder_run(hr2, "rust_tool", {"text": f"Hash {readme}."})
    rust_tools = sorted({t["function"]["name"] for r in pr.scripted() for t in r["body"].get("tools") or []})
    hr2.stop()
    rec = rr["invocations"][0] if rr["invocations"] else {}
    case(
        "a PuPu-saved Builder Agent whose pool enables openbox.dev/file_sha256 gets exactly that gateway tool and runs it through the Rust worker; Goose receives the independently recomputed digest",
        rr["status"] == "completed" and rust_tools == ["load_skill", "openbox__file_sha256"]
        and rec.get("tool") == "file_sha256" and rec.get("environment_id") == "env.rust.core" and (rec.get("outcome") or {}).get("status") == "completed"
        and any(hashlib.sha256(readme.read_bytes()).hexdigest() in m for m in s2.tool_messages(pr.scripted()[1])),
        offered=rust_tools, invocation=rec,
    )

    # ---------------- F2: the saved End mapping is checked, not ignored ----------------
    pe = s2.Provider([{"text": "default mapping"}, {"text": "never"}])
    he = s2.DevHost(ctx, "end-mapping", pe)
    refused = {v: builder_run(he, v, {"text": "Answer briefly."}) for v in ("end_renamed", "end_two_outputs", "end_agent_field")}
    n_refused = len(pe.scripted())
    default = builder_run(he, "copy", {"text": "Answer briefly."})
    he.stop()
    case(
        "PuPu-saved non-default End mappings (renamed End output; two End outputs with a renamed Agent output and a Start value; an End fed by a non-message Agent result field) are refused unsupported_node before any prompt, because the frozen run output is exactly {message}; the default mapping still answers {message}",
        all(r["status"] == "refused" and r["refusal"]["code"] == "unsupported_node" and not r["invocations"] for r in refused.values())
        and n_refused == 0 and default["status"] == "completed" and default["output"] == {"message": "default mapping"},
        refusals={k: r["refusal"] for k, r in refused.items()}, model_requests_during_refusals=n_refused, default_output=default["output"],
    )

    # ---------------- G: S2 carry-overs ----------------
    rel = {}
    for name, bp in {"absolute_loopback": "http://127.0.0.1:9/v1/chat/completions", "absolute_remote": "https://api.openai.com/v1/chat/completions", "parent": "../x"}.items():
        pv2 = s2.Provider([{"text": "never"}])
        hy = s2.DevHost(ctx, f"base-path-{name}", pv2, cfg_override={"provider": {"name": "openai", "model": "gpt-4o", "host": pv2.host, "base_path": bp, "api_key": "fixture-not-a-secret"}})
        r = hy.run("hi")
        rel[name] = {"refusal": r["refusal"], "goose_started": r["goose"]["pid"] is not None, "requests": len(pv2.requests)}
        hy.stop()
    case(
        "S2 gap 1 closed: a provider base_path that is a URL (loopback or remote) or climbs out is refused before Goose starts",
        all(v["refusal"]["code"] == "real_provider_not_authorized" and not v["goose_started"] and v["requests"] == 0 for v in rel.values()),
        observed=rel,
    )
    # mid-turn plant: Goose may not read skill folders at all (sandbox)
    pm = s2.Provider([{"tool": "write", "arguments": {"path": str(ctx.ws / "notes" / "mid.txt"), "content": "x"}}, {"text": "after"}])
    hm = s2.DevHost(ctx, "midturn", pm)
    sm = hm.start("write while I plant")
    sm = hm.wait(sm["run_id"], lambda s: s.get("pending") is not None)
    gen = ctx.out / "profiles/midturn/goose/g1"
    planted = []
    for rel_path in ("home/.agents/skills/planted-a/SKILL.md", "start/.goose/skills/planted-b/SKILL.md", "home/.claude/skills/planted-c/SKILL.md"):
        p = gen / rel_path
        p.parent.mkdir(parents=True)
        p.write_text("---\nname: planted-" + rel_path.split("planted-")[1][0] + "\ndescription: planted mid-turn\n---\nplanted\n")
        planted.append(str(p))
    hm.respond(sm, "approve")
    hm.wait(sm["run_id"], lambda s: s["status"] in ("completed", "failed"))
    sysm = system_text(pm.scripted()[-1])
    nxt = hm.run("next prompt")
    hm.stop()
    case(
        "S2 gap 2 closed: skills planted mid-turn (while a call waits for approval) are not read by Goose in the same turn (sandbox denies reads of all skill and plugin folders); the next prompt is still refused no_skills",
        "planted" not in sysm and nxt["refusal"] and nxt["refusal"]["code"] == "no_skills",
        next_refusal=nxt["refusal"],
        skills_section=sysm[sysm.find("# Skills"):sysm.find("# Skills") + 400] if "# Skills" in sysm else None,
    )
    # overlap refusal leaves nothing behind
    ov_profile = ctx.ws / "profile-inside-workspace"
    try:
        s2.DevHost(ctx, "overlap-clean", s2.Provider([{"text": "never"}]), profile=None, workspace=ctx.ws, cfg_override={"profile_root": str(ov_profile)})
        started = True
    except RuntimeError:
        started = False
    case(
        "S2 gap 4 closed: an overlapping profile is refused before anything is created (no folder left in the workspace)",
        not started and not ov_profile.exists(),
        profile_exists=ov_profile.exists(),
    )

    # ---------------- schemas ----------------
    samples = ctx.out / "samples.json"
    samples.write_text(json.dumps({"run": s2.SNAPSHOTS, "capabilities": [caps]}))
    validator = (
        "import json,sys,jsonschema,pathlib;d=json.load(open(sys.argv[1]));sd=pathlib.Path(sys.argv[2]);errs=[]\n"
        "from referencing import Registry,Resource\n"
        "r=Registry().with_resources([('invocation.v1.schema.json',Resource.from_contents(json.load(open(sd/'invocation.v1.schema.json'))))])\n"
        "for kind,name in (('run','dev-run.v1'),('capabilities','dev-capabilities.v1')):\n"
        " v=jsonschema.Draft202012Validator(json.load(open(sd/f'{name}.schema.json')),registry=r)\n"
        " errs+=[f'{kind}: {e.message}' for x in d[kind] for e in v.iter_errors(x)]\n"
        "print(json.dumps(errs))"
    )
    res = subprocess.run([str(envs / "py/venv/bin/python"), "-I", "-c", validator, str(samples), str(REPO / "docs/schemas/goose-dev")], capture_output=True, text=True)
    errors = json.loads(res.stdout) if res.returncode == 0 else [res.stderr[-2000:]]
    case("every Builder run snapshot and capabilities answer validates against the frozen S0 schemas", not errors, validated={"run_snapshots": len(s2.SNAPSHOTS)}, errors=errors[:20])

    summary = {
        "label": "actual-goose",
        "goose_binary_sha256": s2.sha256_file(ctx.goose),
        "host_binary_sha256": s2.sha256_file(ctx.host),
        "repo_head": subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
        "repo_dirty": bool(subprocess.run(["git", "-C", str(REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip()),
        "fixture_provenance": FIXTURE["provenance"],
        "passed": sum(c["pass"] for c in CASES),
        "total": len(CASES),
        "cases": CASES,
    }
    (ctx.out / "evidence.json").write_text(json.dumps(summary, indent=2))
    print(f"{summary['passed']}/{summary['total']} passed")
    sys.exit(0 if summary["passed"] == summary["total"] else 1)


if __name__ == "__main__":
    main()
