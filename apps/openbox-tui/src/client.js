import { closeSync, readSync } from "node:fs";

const MAX_BOOTSTRAP_BYTES = 4096;
const MAX_JSON_BYTES = 1024 * 1024;
const VERSION = { major: 1, minor: 0 };
const PROXY_ENV = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"];

export class HostError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "HostError";
    this.code = code;
  }
}

function parseJson(value) {
  try {
    return JSON.parse(value);
  } catch {
    throw new HostError("ProtocolError", "The Host sent malformed JSON.");
  }
}

export function readBootstrap(fd = 3) {
  const buffer = Buffer.alloc(MAX_BOOTSTRAP_BYTES + 1);
  let offset = 0;
  try {
    while (offset < buffer.length) {
      const count = readSync(fd, buffer, offset, buffer.length - offset, null);
      if (count === 0) break;
      offset += count;
    }
  } catch {
    throw new HostError("InvalidBootstrap", "Connect the launcher's private pipe to descriptor 3.");
  } finally {
    try {
      closeSync(fd);
    } catch {
      // An unopened descriptor has nothing to close.
    }
  }
  if (offset === buffer.length) {
    throw new HostError("InvalidBootstrap", "The launcher's bootstrap record is too large.");
  }
  try {
    return JSON.parse(buffer.toString("utf8", 0, offset));
  } catch {
    throw new HostError("InvalidBootstrap", "The launcher must send a JSON bootstrap record on descriptor 3.");
  }
}

function validateBootstrap(bootstrap) {
  const { endpoint, token } = bootstrap ?? {};
  const match = typeof endpoint === "string" && /^http:\/\/127\.0\.0\.1:([0-9]{1,5})$/.exec(endpoint);
  if (!match || Number(match[1]) < 1 || Number(match[1]) > 65535 ||
      typeof token !== "string" || !/^[\w.~+/-]+={0,2}$/.test(token)) {
    throw new HostError("InvalidBootstrap", "Expected a loopback Host endpoint and a private bearer token.");
  }
  return { endpoint, token };
}

function errorFromWire(error, token) {
  if (typeof error?.code !== "string" || typeof error.message !== "string") {
    return new HostError("ProtocolError", "The Host sent an invalid error response.");
  }
  return new HostError(error.code.replaceAll(token, "[redacted]"), error.message.replaceAll(token, "[redacted]"));
}

async function boundedJson(response) {
  if (!response.body) {
    throw new HostError("ProtocolError", "The Host sent an empty response.");
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let data = "";
  let bytes = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return parseJson(data + decoder.decode());
      bytes += value.byteLength;
      if (bytes > MAX_JSON_BYTES) {
        throw new HostError("ResourceExhausted", "The Host response exceeds the client size limit.");
      }
      data += decoder.decode(value, { stream: true });
    }
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

// OpenBox emits named, newline-delimited SSE events. A single reader owns the event order.
export async function* readEventStream(body) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  let name = "";
  let data = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      pending += decoder.decode(value, { stream: true });
      let lineEnd;
      while ((lineEnd = pending.indexOf("\n")) !== -1) {
        const line = pending.slice(0, lineEnd).replace(/\r$/, "");
        pending = pending.slice(lineEnd + 1);
        if (!line) {
          if (data !== "") yield { name, payload: parseJson(data) };
          name = "";
          data = "";
        } else if (line.startsWith("event:")) {
          name = line.slice(6).trim();
        } else if (line.startsWith("data:")) {
          const text = line.slice(5).replace(/^ /, "");
          data = data ? data + "\n" + text : text;
        }
        if (data.length > MAX_JSON_BYTES) {
          throw new HostError("ResourceExhausted", "A Host event exceeds the client size limit.");
        }
      }
      if (pending.length + data.length > MAX_JSON_BYTES) {
        throw new HostError("ResourceExhausted", "A Host event exceeds the client size limit.");
      }
    }
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

export function scopeOf({ epoch, session_id, generation }) {
  if ([epoch, session_id, generation].some(value => typeof value !== "string" || !value)) {
    throw new HostError("ProtocolError", "The Host sent an invalid session identity.");
  }
  return { epoch, session_id, generation };
}

export function inScope(value, scope) {
  return value?.epoch === scope.epoch && value?.session_id === scope.session_id &&
    value?.generation === scope.generation;
}

function cursorNumber(cursor) {
  if (typeof cursor !== "string" || !/^(?:0|[1-9][0-9]{0,19})$/.test(cursor)) {
    throw new HostError("ProtocolError", "The Host sent an invalid event cursor.");
  }
  return BigInt(cursor);
}

export function isNextCursor(previous, next) {
  const expected = cursorNumber(previous) + 1n;
  const current = cursorNumber(next);
  if (current > expected) {
    throw new HostError("CursorGap", "The Host event stream skipped part of the run.");
  }
  return current === expected;
}

export function createHostClient(bootstrap) {
  const { endpoint, token } = validateBootstrap(bootstrap);
  const authorization = `Bearer ${token}`;

  return {
    async control(type, fields = {}, signal) {
      const request_id = crypto.randomUUID();
      try {
        const timeout = AbortSignal.timeout(5000);
        const response = await localFetch(`${endpoint}/v1/control`, {
          method: "POST",
          headers: { authorization, "content-type": "application/json" },
          body: JSON.stringify({ version: VERSION, request_id, command: { ...fields, type } }),
          redirect: "error",
          signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
        });
        const reply = await boundedJson(response);
        if (reply?.request_id !== request_id) {
          if (response.status === 401 || response.status === 403) {
            throw new HostError("PermissionDenied", "The Host refused this connection.");
          }
          throw new HostError("ProtocolError", "The Host response could not be matched to the request.");
        }
        if (reply.error) throw errorFromWire(reply.error, token);
        if (!response.ok || !Object.hasOwn(reply, "result")) {
          throw new HostError("ProtocolError", "The Host sent an invalid control response.");
        }
        return reply.result;
      } catch (error) {
        if (error instanceof HostError) throw error;
        throw new HostError("TransportLost", "The Host did not confirm the operation. Query its original ID.");
      }
    },

    async *events(scope, after, signal) {
      const query = new URLSearchParams({ ...scope, after });
      try {
        const response = await localFetch(`${endpoint}/v1/events?${query}`, {
          headers: { authorization, accept: "text/event-stream" },
          redirect: "error",
          signal,
        });
        if (!response.ok) {
          const reply = await boundedJson(response);
          throw errorFromWire(reply?.error ?? reply, token);
        }
        if (!response.body || !response.headers.get("content-type")?.startsWith("text/event-stream")) {
          throw new HostError("ProtocolError", "The Host did not return an event stream.");
        }
        for await (const { name, payload } of readEventStream(response.body)) {
          if (name === "error") throw errorFromWire(payload?.error ?? payload, token);
          if (name !== "update") {
            throw new HostError("Unsupported", "The Host sent an unsupported event. Refresh to query the run.");
          }
          yield payload;
        }
        if (!signal?.aborted) {
          throw new HostError("TransportLost", "The Host event stream was disconnected.");
        }
      } catch (error) {
        if (signal?.aborted) return;
        if (error instanceof HostError) throw error;
        throw new HostError("TransportLost", "The Host event stream was disconnected.");
      }
    },
  };
}

function localFetch(url, options) {
  // Bun 1.3.14 can route fetch through ambient proxies. The fixture token stays on loopback.
  if (PROXY_ENV.some(key => process.env[key])) {
    throw new HostError("InvalidBootstrap", "Start OpenTUI through its local launcher to bypass HTTP proxies.");
  }
  return fetch(url, options);
}

export async function openFixtureSession(client) {
  const { epoch, binding, offline_diagnostics } = await client.control("negotiate");
  const initial = await client.control("open_session", { epoch, expected_revision: binding?.revision ?? "1" });
  return { initial, diagnostics: offline_diagnostics };
}
