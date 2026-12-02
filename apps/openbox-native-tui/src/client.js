const UUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const phases = new Set([
  "idle", "running", "awaiting_approval", "settling_approval", "cancel_requested",
  "completed", "denied", "cancelled", "failed",
]);

async function readBootstrap(stdout) {
  const reader = stdout.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const timeout = setTimeout(() => { void reader.cancel().catch(() => {}); }, 5000);
  let pending = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) throw new Error("Rust Host did not send a bootstrap record.");
      pending += decoder.decode(value, { stream: true });
      if (pending.length > 4096) throw new Error("Oversized Rust Host bootstrap.");
      if (!pending.endsWith("\n")) continue;
      const { version, endpoint, token, run_id } = JSON.parse(pending);
      const port = typeof endpoint === "string" && /^http:\/\/127\.0\.0\.1:([0-9]{1,5})$/.exec(endpoint);
      if (version !== 1 || !port || +port[1] < 1 || +port[1] > 65535 ||
          typeof token !== "string" || !/^[0-9a-f]{64}$/.test(token) || !UUID.test(run_id)) {
        throw new Error("Invalid Rust Host bootstrap.");
      }
      return { endpoint, token, run_id };
    }
  } finally {
    clearTimeout(timeout);
    reader.releaseLock();
  }
}

export async function startHost(binary, endpoint, model, window) {
  // Keep the private Host credential on loopback even with ambient Bun proxies.
  for (const key of ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"]) {
    delete process.env[key];
  }
  const child = Bun.spawn([binary, endpoint, model, window], { stdin: "pipe", stdout: "pipe", stderr: "ignore" });

  async function close() {
    child.stdin.end();
    const timeout = setTimeout(() => child.kill("SIGKILL"), 3000);
    try {
      await child.exited;
    } finally {
      clearTimeout(timeout);
    }
  }

  try {
    const bootstrap = await readBootstrap(child.stdout);
    return { client: makeClient(bootstrap), close };
  } catch {
    await close();
    throw new Error("Could not start the Rust Host. Check the binary, the model, and the loopback address.");
  }
}

function makeClient({ endpoint, token, run_id }) {
  const authorization = `Bearer ${token}`;
  return {
    async command(type, fields) {
      const response = await fetch(`${endpoint}/v1/control`, {
        method: "POST",
        headers: { authorization, "content-type": "application/json" },
        body: JSON.stringify({ type, run_id, ...fields }),
        redirect: "error",
        signal: AbortSignal.timeout(3000),
      });
      if (response.status !== 202) throw new Error(`Rust Host rejected the command (${response.status}).`);
    },

    async *snapshots(signal) {
      const response = await fetch(`${endpoint}/v1/events`, {
        headers: { authorization, accept: "text/event-stream" },
        redirect: "error",
        signal,
      });
      if (!response.ok || !response.body || !response.headers.get("content-type")?.startsWith("text/event-stream")) {
        throw new Error("Rust Host event stream unavailable.");
      }
      const decoder = new TextDecoder("utf-8", { fatal: true });
      let pending = "";
      let revision = -1;
      for await (const chunk of response.body) {
        pending += decoder.decode(chunk, { stream: true });
        if (pending.length > 1024 * 1024) throw new Error("Oversized Rust Host snapshot.");
        let boundary;
        while ((boundary = pending.indexOf("\n\n")) >= 0) {
          const frame = pending.slice(0, boundary);
          pending = pending.slice(boundary + 2);
          if (frame.startsWith(":")) continue;
          const prefix = "event: snapshot\ndata: ";
          if (!frame.startsWith(prefix)) throw new Error("Unexpected Rust Host event.");
          const view = JSON.parse(frame.slice(prefix.length));
          if (view.run_id !== run_id || !Number.isSafeInteger(view.revision) ||
              typeof view.model !== "string" || !phases.has(view.phase) ||
              (view.phase === "awaiting_approval" &&
                (!UUID.test(view.approval?.id) || typeof view.approval.text !== "string"))) {
            throw new Error("Rust Host snapshot did not match the active run.");
          }
          if (view.revision <= revision) continue;
          revision = view.revision;
          yield view;
        }
      }
      if (!signal.aborted) throw new Error("Rust Host event stream disconnected.");
    },
  };
}
