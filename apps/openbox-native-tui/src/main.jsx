import { createCliRenderer } from "@opentui/core";
import { createRoot, useKeyboard } from "@opentui/react";
import { useEffect, useRef, useState } from "react";
import { startHost } from "./client.js";

const colors = {
  background: "#111a26",
  panel: "#1c2a3a",
  text: "#e6edf5",
  muted: "#a0b2c6",
  accent: "#8ee0ce",
  approval: "#ffcf82",
  error: "#ffb4aa",
};
const labels = {
  idle: "Ready",
  running: "Waiting for model",
  awaiting_approval: "Awaiting approval",
  settling_approval: "Processing decision",
  cancel_requested: "Cancelling",
  completed: "Completed",
  denied: "Denied",
  cancelled: "Cancelled",
  failed: "Failed",
};

function printable(value) {
  return typeof value === "string"
    ? value.replace(/[\p{Cc}\p{Cf}]/gu, char => `\\u{${char.codePointAt(0).toString(16)}}`)
    : "";
}

function Session({ client, quit }) {
  const editor = useRef(null);
  const scroll = useRef(null);
  const controls = useRef(new Set());
  const [view, setView] = useState(null);
  const [notice, setNotice] = useState("");
  const [connected, setConnected] = useState(true);
  const phase = view?.phase;
  const pending = view?.approval;
  const result = view?.result;
  const canCancel = phase === "running" || phase === "awaiting_approval" || phase === "settling_approval";

  useEffect(() => {
    const abort = new AbortController();
    async function observe() {
      try {
        for await (const snapshot of client.snapshots(abort.signal)) setView(snapshot);
      } catch {
        if (abort.signal.aborted) return;
        setConnected(false);
        setNotice("Lost connection. The run result is unconfirmed.");
      }
    }
    void observe();
    return () => abort.abort();
  }, [client]);

  async function command(type, fields = {}) {
    if (!connected || controls.current.has(type)) return;
    controls.current.add(type);
    try {
      setNotice("");
      await client.command(type, fields);
    } catch (error) {
      setNotice(printable(error.message) || "Command result unconfirmed.");
    } finally {
      controls.current.delete(type);
    }
  }

  useKeyboard(key => {
    if (key.name === "f10" || (key.ctrl && key.name === "c")) {
      key.preventDefault();
      quit();
    } else if (phase !== "idle" && (key.name === "pageup" || key.name === "pagedown")) {
      key.preventDefault();
      scroll.current?.scrollBy(key.name === "pageup" ? -1 : 1, "viewport");
    } else if (view && key.name === "f2" && phase === "idle") {
      key.preventDefault();
      const prompt = editor.current?.plainText;
      if (prompt?.trim()) void command("start", { prompt });
    } else if (pending && phase === "awaiting_approval" && (key.name === "f3" || key.name === "f4")) {
      key.preventDefault();
      void command("respond", { approval_id: pending.id, decision: key.name === "f3" ? "allow" : "deny" });
    } else if (key.name === "f5" && canCancel) {
      key.preventDefault();
      void command("cancel");
    }
  });

  return (
    <box width="100%" height="100%" padding={1} flexDirection="column" backgroundColor={colors.background}>
      <text height={1} flexShrink={0} fg={colors.accent}>OpenBox</text>
      <text height={1} flexShrink={0} fg={colors.muted}>{view ? printable(view.model) : "Connecting to Rust Host"}</text>
      <scrollbox ref={scroll} flexGrow={1} flexBasis={0} minHeight={1}>
        <text fg={pending ? colors.approval : colors.text}>{labels[phase] ?? "Connecting"}</text>
        {pending && <box flexDirection="column">
          <text fg={colors.approval}>sha256_text</text>
          <text fg={colors.text} wrapMode="char">{`Tool text: ${printable(pending.text)}`}</text>
          <text fg={colors.muted}>{`Call: ${printable(pending.call_id)}`}</text>
        </box>}
        {result && <box flexDirection="column">
          {result.answer && <text fg={colors.text} wrapMode="char">{printable(result.answer)}</text>}
          {result.error && <text fg={colors.error} wrapMode="char">{printable(result.error)}</text>}
          {result.receipt && <>
            <text fg={colors.accent} wrapMode="char">{`SHA-256 receipt: ${printable(result.receipt.digest)}`}</text>
            <text fg={colors.muted}>{`Call: ${printable(result.receipt.call_id)}`}</text>
          </>}
          <text fg={colors.muted}>{`Model requests: ${result.model_requests}`}</text>
          {result.turns.map((turn, index) => (
            <text key={index} fg={colors.muted}>{`Round ${index + 1} tokens: ${turn.input_tokens ?? "—"} in · ${turn.output_tokens ?? "—"} out`}</text>
          ))}
        </box>}
      </scrollbox>
      {notice && <text fg={colors.error} wrapMode="char">{notice}</text>}
      {phase === "idle" && <textarea
        ref={editor} focused height={3} flexShrink={0} placeholder="Task"
        backgroundColor={colors.panel} focusedBackgroundColor={colors.panel} textColor={colors.text}
      />}
      <text height={1} flexShrink={0} fg={colors.muted}>{
        phase === "idle" ? "F2 Run · F10 Quit" :
          pending ? "F3 Allow · F4 Deny · F5 Cancel · PgUp/PgDn View · F10 Quit" :
            canCancel ? "F5 Cancel · F10 Quit" : "F10 Quit"
      }</text>
    </box>
  );
}

async function main() {
  const [binary, endpoint = "127.0.0.1:11434", model = "qwen3:14b", window = "8192", ...rest] = process.argv.slice(2);
  if (!binary || rest.length) {
    throw new Error("Usage: bun src/main.jsx <rust-host-binary> [ollama-address] [model] [num_ctx]");
  }
  const host = await startHost(binary, endpoint, model, window);
  try {
    const renderer = await createCliRenderer({ exitOnCtrlC: false, exitSignals: [] });
    const quit = () => renderer.destroy();
    const signals = ["SIGINT", "SIGTERM", "SIGHUP"];
    for (const signal of signals) process.once(signal, quit);
    renderer.on("render:error", () => {
      process.exitCode = 1;
      quit();
    });
    try {
      createRoot(renderer).render(<Session client={host.client} quit={quit} />);
      await renderer.closed;
    } finally {
      for (const signal of signals) process.off(signal, quit);
      renderer.destroy();
      await renderer.closed;
    }
  } finally {
    await host.close();
  }
}

try {
  await main();
} catch (error) {
  console.error(printable(error.message));
  process.exitCode = 1;
}
