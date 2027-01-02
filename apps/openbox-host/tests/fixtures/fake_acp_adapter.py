#!/usr/bin/python3 -I
"""Test-only ACP adapter stub for the Host's pre-dispatch gate tests.

It is never staged or shipped. Behaviour comes from `fake-mode` next to this
file (the Host clears the environment). Every `session/prompt` it receives is
appended to `prompts.log` next to this file, so tests count prompts at the
adapter itself, independently of Host state or logs.
"""
import json
import os
import sys
import time
import uuid

HERE = os.path.dirname(os.path.realpath(__file__))
def mode():
    return open(os.path.join(HERE, "fake-mode")).read().strip()


MODE = mode()
NAME = "@agentclientprotocol/claude-agent-acp"


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def select(ident, category, current, values):
    return {"id": ident, "name": ident, "category": category, "type": "select", "currentValue": current,
            "options": [{"value": v, "name": v} for v in values]}


CONFIG = {"mode": "default", "model": "m1", "effort": "high"}


def config_options(drop_mode=False):
    options = [select("model", "model", CONFIG["model"], ("m1", "m2")),
               select("effort", "thought_level", CONFIG["effort"], ("high", "low"))]
    if not drop_mode:
        options.insert(0, select("mode", "mode", CONFIG["mode"],
                                 ("default", "acceptEdits", "bypassPermissions")))
    return {"configOptions": options}


def log(name, value):
    with open(os.path.join(HERE, name), "a") as out:
        out.write(json.dumps(value) + "\n")


def call(ident, method, params):
    """Send a request to the Host (as ACP client) and wait for its answer."""
    send({"jsonrpc": "2.0", "id": ident, "method": method, "params": params})
    for reply in sys.stdin:
        reply = json.loads(reply)
        if reply.get("id") == ident and "method" not in reply:
            return reply


def ask_question(session):
    """A canonical Claude AskUserQuestion: tool_call update, then a form
    elicitation for that tool call, then a separate permission request."""
    call_id = "toolu_fixture_question"
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": {
        "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "AskUserQuestion",
        "title": "AskUserQuestion", "kind": "other", "status": "pending", "rawInput": {},
        "_meta": {"claudeCode": {"toolName": "AskUserQuestion"}}}}})
    log("elicitation.log", call("q-1", "elicitation/create", {
        "sessionId": session, "toolCallId": call_id, "mode": "form", "message": "Pick one",
        "requestedSchema": {"type": "object", "required": ["choice"], "properties": {"choice": {
            "type": "string", "title": "Choice",
            "oneOf": [{"const": "alpha", "title": "Alpha"}, {"const": "beta", "title": "Beta"}]}}}}))
    log("permission.log", call("p-1", "session/request_permission", {
        "sessionId": session,
        "toolCall": {"toolCallId": "toolu_fixture_write", "title": "Write", "rawInput": {}},
        "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}))


while True:
    MODE = mode()
    # stdin-stall: read at most 64 KiB of a frame, then stop reading stdin
    # while staying alive, so a large prompt frame is left partly written.
    raw = sys.stdin.buffer.readline(65536 if MODE == "stdin-stall" else -1)
    if not raw:
        break
    if not raw.endswith(b"\n"):
        log("stall.log", len(raw))
        time.sleep(3600)
    line = raw.decode()
    message = json.loads(line)
    method, ident = message.get("method"), message.get("id")
    if ident is None:
        continue
    if method == "initialize":
        log("init.log", message.get("params", {}).get("clientCapabilities"))
        version = 2 if MODE == "protocol-v2" else 1
        result = {"protocolVersion": version, "agentInfo": {"name": NAME, "version": "0.113.0"},
                  "agentCapabilities": {"loadSession": True, "promptCapabilities": {}}}
    elif method == "auth/status":
        result = {"state": "authenticated"}
    elif method == "session/new":
        # Each session/new gets its own ID, logged so tests can tell sessions apart.
        new_session = str(uuid.uuid4())
        if MODE == "reuse-first-session" and os.path.exists(os.path.join(HERE, "sessions.log")):
            # Deliberately reports an earlier session ID again.
            new_session = json.loads(open(os.path.join(HERE, "sessions.log")).readline())
        log("sessions.log", new_session)
        result = {"sessionId": new_session,
                  "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]},
                  **config_options()}
    elif method == "session/load":
        # Replay the stored history, as a real adapter does on load.
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": message["params"].get("sessionId"),
            "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "hello"}}}})
        result = {"modes": {"currentModeId": CONFIG["mode"], "availableModes": [{"id": "default", "name": "Default"}]},
                  **config_options()}
    elif method == "session/set_config_option":
        key, value = message["params"].get("configId"), message["params"].get("value")
        if key == "mode" and MODE == "mode-refused":
            send({"jsonrpc": "2.0", "id": ident, "error": {"code": -32602, "message": "mode not accepted"}})
            continue
        CONFIG[key] = value
        # mode-wrong: success, but a weaker mode applied. mode-missing: no
        # mode in the read-back. model-*: the mode read back right after it
        # was set is fine, but a later model change degrades or drops it.
        if key == "mode" and MODE == "mode-wrong":
            CONFIG["mode"] = "bypassPermissions"
        if key == "model" and MODE == "model-degrades-mode":
            CONFIG["mode"] = "bypassPermissions"
        result = config_options(drop_mode=MODE == "mode-missing"
                                or (key != "mode" and MODE == "model-drops-mode"))
    elif method == "session/prompt":
        log("prompts.log", message.get("params", {}).get("sessionId"))
        if MODE == "prompt-no-answer":
            continue
        if MODE in ("prompt-auth-required", "prompt-auth-lookalike"):
            code = -32000 if MODE == "prompt-auth-required" else -32603
            send({"jsonrpc": "2.0", "id": ident, "error": {
                "code": code, "message": "authentication_failed",
                "data": {"detail": "private fixture detail"}
            }})
            continue
        if MODE == "question":
            ask_question(message["params"]["sessionId"])
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    send({"jsonrpc": "2.0", "id": ident, "result": result})
