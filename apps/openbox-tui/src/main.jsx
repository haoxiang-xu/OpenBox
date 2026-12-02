import { createCliRenderer, SyntaxStyle } from "@opentui/core";
import { createRoot, useKeyboard } from "@opentui/react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createHostClient, HostError, inScope, isNextCursor, openFixtureSession, readBootstrap, scopeOf } from "./client.js";

const colors = {
  background: "#101725",
  panel: "#182336",
  primary: "#e7edf8",
  quiet: "#a6b6d0",
  accent: "#86e1d0",
  attention: "#ffd587",
  error: "#ffa5ad",
};
const activeStates = new Set(["running", "awaiting_input", "awaiting_approval", "cancel_requested"]);

function visibleText(text) {
  return typeof text === "string"
    ? text.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g, "")
    : "";
}

function describe(error) {
  return error instanceof HostError
    ? visibleText(`${error.code}: ${error.message}`).slice(0, 250)
    : "Connection failed. Check the Host and reopen the session.";
}

function choiceIndex(question, selection) {
  return question && selection?.id === question.id ? selection.index : 0;
}

function Workbench({ client, initial, detach, syntaxStyle, diagnostics }) {
  const scope = useMemo(() => scopeOf(initial), [initial]);
  const current = useRef(initial);
  const editor = useRef(null);
  const scroll = useRef(null);
  const attempt = useRef(null);
  const controls = useRef(new Set());
  const [view, setView] = useState(initial);
  const [connection, setConnection] = useState("Attached");
  const [notice, setNotice] = useState("");
  const [unconfirmedKey, setUnconfirmedKey] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [approvalOffset, setApprovalOffset] = useState(0);
  const [questionSelection, setQuestionSelection] = useState(null);

  function confirm(operation) {
    const submitted = attempt.current;
    if (!submitted || operation?.key !== submitted.key) return;
    attempt.current = null;
    setUnconfirmedKey(null);
    if (editor.current?.plainText === submitted.text) editor.current.setText("");
  }

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;

    function reset(snapshot) {
      if (!inScope(snapshot, scope)) {
        throw new HostError("ResumeUnavailable", "The original Host session is unavailable.");
      }
      current.current = snapshot;
      setView(snapshot);
      for (const operation of snapshot.operations) confirm(operation);
    }

    async function observe() {
      let recovered = false;
      let readSnapshot = refresh > 0;
      while (!signal.aborted) {
        try {
          if (readSnapshot) {
            const snapshot = await client.control("snapshot", { scope }, signal);
            if (signal.aborted) return;
            reset(snapshot);
            readSnapshot = false;
          }
          setConnection("Attached");
          for await (const event of client.events(scope, current.current.cursor, signal)) {
            if (signal.aborted) return;
            if (!inScope(event, scope) || !isNextCursor(current.current.cursor, event.cursor)) continue;
            if (typeof event.operation?.id !== "string") {
              throw new HostError("ProtocolError", "The Host sent an invalid operation update.");
            }
            const operations = current.current.operations.slice();
            const index = operations.findIndex(operation => operation.id === event.operation.id);
            if (index === -1) operations.push(event.operation);
            else operations[index] = event.operation;
            const next = { ...current.current, cursor: event.cursor, revision: event.revision, operations };
            current.current = next;
            setView(next);
            confirm(event.operation);
            recovered = false;
          }
        } catch (error) {
          if (signal.aborted) return;
          if (!recovered && (error.code === "CursorGap" || error.code === "TransportLost")) {
            recovered = true;
            readSnapshot = true;
            setConnection("Reconnecting");
            continue;
          }
          setConnection("Detached");
          setNotice(`${describe(error)} F6 refreshes the original session.`);
          return;
        }
      }
    }

    void observe();
    return () => controller.abort();
  }, [client, refresh, scope]);

  async function perform(kind, execute) {
    if (controls.current.has(kind)) return;
    controls.current.add(kind);
    try {
      await execute();
    } catch (error) {
      setNotice(describe(error));
    } finally {
      controls.current.delete(kind);
    }
  }

  function submit() {
    void perform("submit", async () => {
      const text = editor.current?.plainText;
      if (!text?.trim()) {
        setNotice("Enter a task before starting a run.");
        return;
      }
      if (attempt.current || current.current.operations.some(operation => activeStates.has(operation.state))) {
        setNotice("Wait for the current run or query the original operation with F6.");
        return;
      }
      const key = crypto.randomUUID();
      attempt.current = { key, text };
      setUnconfirmedKey(key);
      setApprovalOffset(0);
      try {
        const operation = await client.control("submit", {
          scope,
          operation_key: key,
          expected_revision: current.current.revision,
          text,
          scenario: "single",
        });
        confirm(operation);
        setNotice("");
      } catch (error) {
        if (!["TransportLost", "ProtocolError", "ResourceExhausted"].includes(error.code)) {
          attempt.current = null;
          setUnconfirmedKey(null);
        }
        throw error;
      }
    });
  }

  function latestActive() {
    return current.current.operations.findLast(operation => activeStates.has(operation.state));
  }

  function decide(decision) {
    void perform("approval", async () => {
      const operation = latestActive();
      const pending = operation?.approvals.filter(approval => approval.decision === null);
      const approval = pending?.[approvalOffset % pending.length];
      if (!approval || operation.state !== "awaiting_approval") {
        setNotice("There is no pending approval to answer.");
        return;
      }
      await client.control("respond", {
        scope,
        operation_id: operation.id,
        approval_id: approval.id,
        intent_revision: approval.intent_revision,
        decision,
      });
      setApprovalOffset(0);
      setNotice("");
    });
  }

  function chooseQuestionAnswer() {
    const operation = latestActive();
    const question = operation?.state === "awaiting_input" ? operation.question : null;
    if (!question?.choices?.length) return;
    setQuestionSelection(previous => ({
      id: question.id,
      index: (choiceIndex(question, previous) + 1) % question.choices.length,
    }));
  }

  function answerQuestion() {
    void perform("question", async () => {
      const operation = latestActive();
      const question = operation?.state === "awaiting_input" ? operation.question : null;
      const choice = question?.choices?.[choiceIndex(question, questionSelection)];
      if (!choice) return;
      await client.control("answer_question", {
        scope,
        operation_id: operation.id,
        question_id: question.id,
        intent_revision: question.intent_revision,
        choice_id: choice.id,
      });
      setNotice("");
    });
  }

  function stop() {
    void perform("stop", async () => {
      const operation = latestActive();
      if (!operation) {
        setNotice("There is no active run to stop.");
        return;
      }
      await client.control("cancel", { scope, operation_id: operation.id });
      setNotice("");
    });
  }

  function refreshSession() {
    setNotice("");
    setRefresh(value => value + 1);
    const original = attempt.current;
    if (!original) return;
    void perform("query", async () => {
      const operation = await client.control("operation", { scope, operation_key: original.key });
      confirm(operation);
    });
  }

  useKeyboard(key => {
    if (key.repeated && key.name !== "pageup" && key.name !== "pagedown") return;
    switch (key.name) {
      case "f2": submit(); break;
      case "f3": decide("allow"); break;
      case "f4": decide("deny"); break;
      case "f5": stop(); break;
      case "f6": refreshSession(); break;
      case "f7": setApprovalOffset(offset => offset + 1); break;
      case "f8": chooseQuestionAnswer(); break;
      case "f9": answerQuestion(); break;
      case "f10": detach(); break;
      case "pageup": scroll.current?.scrollBy(-1, "viewport"); break;
      case "pagedown": scroll.current?.scrollBy(1, "viewport"); break;
      case "c": if (key.ctrl) detach(); break;
    }
  });

  const active = view.operations.findLast(operation => activeStates.has(operation.state));
  const question = active?.state === "awaiting_input" ? active.question : null;
  const questionIndex = choiceIndex(question, questionSelection);
  const choice = question?.choices?.[questionIndex];
  const pending = active?.approvals.filter(approval => approval.decision === null) ?? [];
  const selected = pending[approvalOffset % pending.length];
  return (
    <box width="100%" height="100%" flexDirection="column" backgroundColor={colors.background} paddingLeft={1} paddingRight={1}>
      <text fg={colors.accent}>OpenBox / C1 Workbench</text>
      <text fg={colors.quiet}>{`${connection} · Offline fixture · ${visibleText(view.bundle_id)}`}</text>
      {diagnostics?.status === "initialize_only" && (
        <text fg={colors.quiet}>{`Offline diagnostics only · ${["codex", "claude"].map(engine => {
          const status = diagnostics.engines?.find(item => item.engine === engine)?.status;
          return `${engine}: ${status === "initialized_offline" ? "initialized" : "unavailable"}`;
        }).join(" · ")} · No engine sessions`}</text>
      )}
      <scrollbox ref={scroll} flexGrow={1} flexShrink={1} minHeight={1} stickyScroll stickyStart="bottom">
        {view.operations.length === 0 && (
          <box paddingTop={1}><text fg={colors.quiet}>Enter a task below and press F2.</text></box>
        )}
        {view.operations.slice(-12).map(operation => (
          <box key={operation.id} paddingTop={1} flexDirection="column">
            <text fg={colors.accent}>{`${visibleText(operation.id)}  ${visibleText(operation.state)}`}</text>
            {/(?:\*\*|__|```|^\s{0,3}(?:#{1,6}\s|[-*+]\s|\d+\.\s|>\s)|\[[^\]]+\]\()/m.test(operation.output) ? (
              <markdown content={visibleText(operation.output).slice(-5000)} syntaxStyle={syntaxStyle} fg={colors.primary} conceal streaming={activeStates.has(operation.state)} />
            ) : (
              <text fg={colors.primary}>{visibleText(operation.output).slice(-5000)}</text>
            )}
            {operation.question?.answer != null && (
              <text fg={colors.quiet}>{`Answered · ${visibleText(operation.question.choices.find(item => item.id === operation.question.answer)?.label)}`}</text>
            )}
            {operation.approvals.map(approval => (
              <text key={approval.id} fg={approval.decision === null ? colors.attention : colors.quiet}>
                {`${visibleText(approval.tool_call_id)}  ${visibleText(approval.decision ?? "pending")}`}
              </text>
            ))}
            {operation.artifact_id && (
              <text fg={colors.quiet}>{`Artifact: ${visibleText(operation.artifact_id)} · Effects: ${operation.effects}`}</text>
            )}
          </box>
        ))}
      </scrollbox>
      {choice && (
        <>
          <text flexShrink={0} fg={colors.attention}>{`Question · ${visibleText(question.prompt)}`}</text>
          <text flexShrink={0} fg={colors.quiet}>{`${questionIndex + 1}/${question.choices.length} · ${visibleText(choice.label)} · F8 Next · F9 Answer`}</text>
        </>
      )}
      {selected && (
        <text fg={colors.attention}>
          {`Approval ${approvalOffset % pending.length + 1}/${pending.length} · ${visibleText(selected.id)} · F3 Allow · F4 Deny${pending.length > 1 ? " · F7 Next" : ""}`}
        </text>
      )}
      {unconfirmedKey && <text fg={colors.attention}>{`Unconfirmed request ${unconfirmedKey} · F6 query`}</text>}
      {notice && <text flexShrink={0} fg={colors.error}>{notice}</text>}
      <textarea ref={editor} height={3} flexShrink={0} focused placeholder="Task draft" backgroundColor={colors.panel} focusedBackgroundColor={colors.panel} textColor={colors.primary} />
      <text fg={colors.quiet}>F2 Run · F5 Stop · F6 Refresh · F10 Detach · PgUp/PgDn Scroll</text>
    </box>
  );
}

async function main() {
  const client = createHostClient(readBootstrap());
  const { initial, diagnostics } = await openFixtureSession(client);
  const renderer = await createCliRenderer({ exitOnCtrlC: false, exitSignals: [] });
  const detach = () => renderer.destroy();
  const renderError = () => {
    process.exitCode = 1;
    renderer.destroy();
  };
  renderer.on("render:error", renderError);
  const signals = ["SIGINT", "SIGTERM", "SIGHUP"];
  for (const signal of signals) process.once(signal, detach);
  try {
    const syntaxStyle = SyntaxStyle.fromStyles({
      "markup.strong": { bold: true },
      "markup.heading": { fg: colors.accent, bold: true },
      "markup.italic": { italic: true },
    }, renderer.nativeScene);
    const root = createRoot(renderer);
    root.render(<Workbench client={client} initial={initial} detach={detach} syntaxStyle={syntaxStyle} diagnostics={diagnostics} />);
    await renderer.closed;
  } finally {
    for (const signal of signals) process.removeListener(signal, detach);
    renderer.destroy();
    await renderer.closed;
  }
}

try {
  await main();
} catch (error) {
  console.error(describe(error));
  process.exitCode = 1;
}
