"""Real loopback HTTP proof; no adapter, credential, VM, or model service."""
import base64
import json
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

BINARY = sys.argv[1]
RUN = {"chat_id": "chat", "run_id": "0" * 32}


def scenario(decision):
    process = subprocess.Popen([BINARY, "--offline-pupu-tool"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        boot = json.loads(process.stdout.readline())
        def post(path, value, token):
            req = urllib.request.Request(boot["endpoint"] + path, json.dumps(value).encode(), {"Content-Type": "application/json", "Authorization": "Bearer " + token}, method="POST")
            try:
                with urllib.request.urlopen(req, timeout=5) as response:
                    return response.status, json.load(response)
            except urllib.error.HTTPError as error:
                return error.code, json.load(error)
        ctl, key = boot["token"], boot["mcp_token"]
        assert ctl != key
        assert post("/mcp", {"jsonrpc":"2.0", "id":1, "method":"tools/list"}, ctl)[0] == 401
        assert post("/v1/offline/start", RUN, ctl)[0] == 200
        assert post("/mcp", {"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{}}, key)[1]["result"]["protocolVersion"] == "2025-03-26"
        assert post("/mcp", {"jsonrpc":"2.0", "id":2, "method":"tools/list"}, key)[1]["result"]["tools"][0]["name"] == "sha256_bytes"
        bad = {"jsonrpc":"2.0", "id":3, "method":"tools/call", "params":{"name":"sha256_bytes", "arguments":{"input_base64":"YWJj", "request_id":"attacker"}}}
        assert post("/mcp", bad, key)[1]["error"]["code"] == -32602
        result = []
        call = {"jsonrpc":"2.0", "id":4, "method":"tools/call", "params":{"name":"sha256_bytes", "arguments":{"input_base64":base64.b64encode(b"abc").decode()}}}
        thread = threading.Thread(target=lambda: result.append(post("/mcp", call, key)))
        thread.start()
        for _ in range(100):
            polled = post("/v1/offline/poll", RUN, ctl)[1]
            if polled["approval"]:
                break
            time.sleep(.01)
        else:
            raise AssertionError("approval absent")
        assert polled["receipt"] is None
        assert post("/mcp", {**call, "id": 5}, key)[1]["error"]["code"] == -32000
        assert post("/mcp", {**call, "id": None}, key)[1]["error"]["code"] == -32600
        assert post("/mcp", {**call, "extra": True}, key)[1]["error"]["code"] == -32600
        aid = polled["approval"]["id"]
        stale = {**RUN,"approval_id":"f"*32,"decision":"allow"}
        assert post("/v1/offline/respond", stale, ctl)[0] == 409
        if decision == "cancel":
            assert post("/v1/offline/cancel", RUN, ctl)[0] == 200
        else:
            reply = {**RUN,"approval_id":aid,"decision":decision}
            assert post("/v1/offline/respond", reply, ctl)[0] == 200
            assert post("/v1/offline/respond", reply, ctl)[0] == 409
        thread.join(5)
        assert not thread.is_alive()
        final = post("/v1/offline/poll", RUN, ctl)[1]
        if decision == "allow":
            receipt = final["receipt"]
            assert final["state"] == "completed" and receipt["digest"] == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            assert receipt["execution_backend"] == "offline_host_in_memory" and len(receipt["request_id"]) == 32
            assert final["approval_history"][0]["receipt"] == receipt
            assert final["approval_history"][0]["request_id"] == receipt["request_id"]
            assert post("/mcp", call, key)[1]["error"]["code"] == -32000
        else:
            assert final["receipt"] is None and result[0][1]["result"]["isError"] is True
            if decision == "cancel": assert final["state"] == "cancelled"
    finally:
        process.terminate()
        process.wait(timeout=5)

for case in ("allow", "deny", "cancel"):
    scenario(case)
print("tool lab: allow, deny, cancel, bearer, bounds, stale, replay passed")
