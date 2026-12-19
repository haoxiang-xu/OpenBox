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
MODE = open(os.path.join(HERE, "fake-mode")).read().strip()
NAME = "@agentclientprotocol/claude-agent-acp"


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    message = json.loads(line)
    method, ident = message.get("method"), message.get("id")
    if ident is None:
        continue
    if method == "initialize":
        version = 2 if MODE == "protocol-v2" else 1
        result = {"protocolVersion": version, "agentInfo": {"name": NAME, "version": "0.113.0"},
                  "agentCapabilities": {"loadSession": False, "promptCapabilities": {}}}
    elif method == "auth/status":
        result = {"state": "authenticated"}
    elif method == "session/new":
        result = {"sessionId": "0f0f0f0f-0000-4000-8000-000000000001",
                  "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]}}
    elif method == "session/set_mode" and MODE == "mode-refused":
        send({"jsonrpc": "2.0", "id": ident, "error": {"code": -32602, "message": "mode not accepted"}})
        continue
    elif method == "session/prompt":
        with open(os.path.join(HERE, "prompts.log"), "a") as log:
            log.write(json.dumps(message.get("params", {}).get("sessionId")) + "\n")
        if MODE == "prompt-no-answer":
            continue
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    send({"jsonrpc": "2.0", "id": ident, "result": result})
