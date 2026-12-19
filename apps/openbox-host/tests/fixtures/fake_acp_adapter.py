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

HERE = os.path.dirname(os.path.realpath(__file__))
def mode():
    return open(os.path.join(HERE, "fake-mode")).read().strip()


MODE = mode()
NAME = "@agentclientprotocol/claude-agent-acp"


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def mode_option(current):
    return {"id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": current,
            "options": [{"value": v, "name": v} for v in ("default", "acceptEdits", "bypassPermissions")]}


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


for line in sys.stdin:
    MODE = mode()
    message = json.loads(line)
    method, ident = message.get("method"), message.get("id")
    if ident is None:
        continue
    if method == "initialize":
        log("init.log", message.get("params", {}).get("clientCapabilities"))
        version = 2 if MODE == "protocol-v2" else 1
        result = {"protocolVersion": version, "agentInfo": {"name": NAME, "version": "0.113.0"},
                  "agentCapabilities": {"loadSession": False, "promptCapabilities": {}}}
    elif method == "auth/status":
        result = {"state": "authenticated"}
    elif method == "session/new":
        result = {"sessionId": "0f0f0f0f-0000-4000-8000-000000000001",
                  "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]},
                  "configOptions": [mode_option("default")]}
    elif method == "session/set_config_option" and message["params"].get("configId") == "mode":
        if MODE == "mode-refused":
            send({"jsonrpc": "2.0", "id": ident, "error": {"code": -32602, "message": "mode not accepted"}})
            continue
        # mode-wrong: success, but a weaker mode applied; mode-missing:
        # success with no mode option in the read-back.
        value = {"mode-wrong": "bypassPermissions"}.get(MODE, message["params"].get("value"))
        result = {"configOptions": [] if MODE == "mode-missing" else [mode_option(value)]}
    elif method == "session/prompt":
        log("prompts.log", message.get("params", {}).get("sessionId"))
        if MODE == "prompt-no-answer":
            continue
        if MODE == "question":
            ask_question(message["params"]["sessionId"])
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    send({"jsonrpc": "2.0", "id": ident, "result": result})
