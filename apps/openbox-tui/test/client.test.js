import { expect, test } from "bun:test";
import { createHostClient, inScope, isNextCursor, openFixtureSession, readEventStream } from "../src/client.js";

test("fixture startup preserves diagnostics separately from its binding", async () => {
  const calls = [];
  const client = { control: async (kind, args) => {
    calls.push([kind, args]);
    return kind === "negotiate"
      ? { epoch: "e", binding: { revision: "2" }, offline_diagnostics: { status: "not_requested" } }
      : { epoch: "e", session_id: "s", generation: "g" };
  } };
  const result = await openFixtureSession(client);
  expect(result.initial.session_id).toBe("s");
  expect(result.diagnostics.status).toBe("not_requested");
  expect(calls[1]).toEqual(["open_session", { epoch: "e", expected_revision: "2" }]);
});

test("decodes split UTF-8 and multiple events across SSE chunks", async () => {
  const encoder = new TextEncoder();
  const bytes = encoder.encode(
    ': ready\r\nevent: update\r\ndata: {"output":"中文🌿"}\r\n\r\n' +
    'event: error\ndata: {"error":{"code":"CursorGap","message":"Read the snapshot."}}\n\n',
  );
  const stream = new ReadableStream({
    start(controller) {
      for (const byte of bytes) controller.enqueue(Uint8Array.of(byte));
      controller.close();
    },
  });
  expect(await Array.fromAsync(readEventStream(stream))).toEqual([
    { name: "update", payload: { output: "中文🌿" } },
    { name: "error", payload: { error: { code: "CursorGap", message: "Read the snapshot." } } },
  ]);
});

test("uses exact ordering, ignores repeat and stale cursors, and fails closed on gaps", () => {
  expect(isNextCursor("9007199254740992", "9007199254740993")).toBe(true);
  expect(isNextCursor("9007199254740993", "9007199254740993")).toBe(false);
  expect(isNextCursor("9007199254740993", "9007199254740992")).toBe(false);
  expect(() => isNextCursor("9007199254740992", "9007199254740994")).toThrow("skipped part");
  expect(() => isNextCursor("1", 2)).toThrow("invalid event cursor");
  expect(inScope(
    { epoch: "one", session_id: "id", generation: "past" },
    { epoch: "one", session_id: "id", generation: "current" },
  )).toBe(false);
});

test("refuses to send Host bearer credentials when an ambient proxy is configured", async () => {
  const previous = process.env.HTTP_PROXY;
  process.env.HTTP_PROXY = "http://127.0.0.1:1";
  try {
    const client = createHostClient({ endpoint: "http://127.0.0.1:2", token: "fixture-token" });
    await expect(client.control("negotiate")).rejects.toMatchObject({ code: "InvalidBootstrap" });
  } finally {
    if (previous === undefined) delete process.env.HTTP_PROXY;
    else process.env.HTTP_PROXY = previous;
  }
});
