"""Regenerate the fixed canonical producer samples for H08-B0.

The samples are produced by the real Unchain durable journal path
(CanonicalSemanticEventProjector + DurableEventSink + DurableToolBoundary)
from a pinned Unchain commit, with in-memory journal/artifact stores. No
model, provider, network or tool execution is involved: tool results are
fixed values handed to DurableToolBoundary.persist_result.

Usage (Unchain checkout pinned to the commit recorded in PRODUCER_COMMIT):
    python3 -I generate_unchain_samples.py <unchain-checkout> <out-dir>
"""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path

PRODUCER_COMMIT = "9fa24966c26937cb47ff45838935c105408d8b08"


def main() -> int:
    unchain = Path(sys.argv[1]).resolve()
    out = Path(sys.argv[2]).resolve()
    head = subprocess.run(
        ["git", "-C", str(unchain), "rev-parse", "HEAD"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    dirty = subprocess.run(
        ["git", "-C", str(unchain), "status", "--porcelain", "--", "src"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    if head != PRODUCER_COMMIT or dirty:
        raise SystemExit(f"unchain checkout must be clean at {PRODUCER_COMMIT}, got {head} dirty={bool(dirty)}")
    sys.path.insert(0, str(unchain / "src"))

    from unchain.context import (
        ArtifactService,
        CanonicalSemanticEventProjector,
        DurableToolBoundary,
        DurableToolApprovalState,
        DurableToolExecutionSubject,
        DurableToolRouteKind,
    )
    from unchain.context.checkpoints import checkpoint_event_sha256
    from unchain.context.ports import BoundArtifactRepository
    from unchain.execution import ExecutionFence
    from unchain.journal import (
        ArtifactRef, AttemptRef, BoundToolReceiptIndex, DurableEventSink,
        EventCursor, GenerationRef, JournalAppendResult, JournalEvent,
        JournalPage, ResourceRef, ToolExecutionReceiptLookup,
    )
    from unchain.journal.snapshot import capture_journal_snapshot

    def digest(value) -> str:
        return hashlib.sha256(json.dumps(value, ensure_ascii=False, sort_keys=True,
                                         separators=(",", ":"), allow_nan=False).encode()).hexdigest()

    class Journal(BoundToolReceiptIndex):
        def __init__(self, execution_id: str) -> None:
            super().__init__(execution_id)
            self.events: list[JournalEvent] = []
            self.ops: dict[str, JournalEvent] = {}

        def append(self, *, request):
            prior = self.ops.get(request.operation.operation_id)
            if prior is not None:
                return JournalAppendResult(prior, EventCursor(prior.store_seq, prior.event_id), duplicate=True)
            event = JournalEvent(event_id=request.event_id, event_type=request.event_type,
                                 attempt=request.attempt, operation=request.operation,
                                 store_seq=len(self.events) + 1, payload=request.payload,
                                 resource_refs=request.resource_refs)
            self.events.append(event)
            self.ops[request.operation.operation_id] = event
            return JournalAppendResult(event, EventCursor(event.store_seq, event.event_id), duplicate=False)

        def read(self, *, after=None, limit=100):
            start = after.store_seq if after is not None else 0
            events = tuple(self.events[start:start + limit])
            cursor = EventCursor(events[-1].store_seq, events[-1].event_id) if events else after
            return JournalPage(events=events, next_cursor=cursor, has_more=start + len(events) < len(self.events))

        def capture_snapshot(self, *, max_events=10_000, max_bytes=32 * 1024 * 1024):
            return capture_journal_snapshot(execution_id=self.execution_id, events=tuple(self.events))

        def lookup_tool_execution_receipts(self, *, attempt, call_id):
            found = tuple(e for e in self.events if e.attempt == attempt and e.payload.get("call_id") == call_id
                          and e.event_type in {"tool_call", "tool.started", "tool.subagent_completion.sealed", "tool_result", "tool.result"})
            return ToolExecutionReceiptLookup(attempt=attempt, call_id=call_id, events=found[:4], overflow=len(found) > 4)

    class Artifacts(BoundArtifactRepository):
        def __init__(self, execution_id: str) -> None:
            super().__init__(execution_id)
            self.by_op: dict = {}
            self.by_id: dict = {}

        def put(self, *, content, media_type, operation, preview=""):
            prior = self.by_op.get(operation.operation_id)
            if prior is not None:
                return prior
            sha = hashlib.sha256(content).hexdigest()
            art = ArtifactRef(ResourceRef("artifact", sha, 1), media_type, len(content), sha, preview)
            self.by_op[operation.operation_id] = art
            self.by_id[art.ref.resource_id] = (art, content)
            return art

        def read_verified(self, *, artifact, offset=0, limit=65_536):
            return self.by_id[artifact.ref.resource_id][1][offset:offset + limit]

        def read_full_verified(self, *, artifact):
            return self.by_id[artifact.ref.resource_id][1]

    def redact(content: bytes, media_type: str) -> bytes:
        # Producer-side sanitizer: the raw credential never reaches the journal.
        return content.replace(b"sk-live-0000-example", b"[REDACTED]")

    class Chat:
        def __init__(self, execution_id: str, repository=None) -> None:
            self.execution_id = execution_id
            # `repository`: Unchain's own SQLite store bound to the execution,
            # serving as both journal and artifact repository. Without it the
            # in-memory doubles above are used (samples chat-a and chat-b).
            self.journal = repository if repository is not None else Journal(execution_id)
            self.artifacts = ArtifactService(
                repository if repository is not None else Artifacts(execution_id),
                sanitizer=redact,
            )
            self.turn = 0

        def events(self):
            if isinstance(self.journal, Journal):
                return list(self.journal.events)
            out, cursor = [], None
            while True:
                page = self.journal.read(after=cursor, limit=100)
                out.extend(page.events)
                cursor = page.next_cursor
                if not page.has_more:
                    return out

        def begin(self):
            self.turn += 1
            attempt = AttemptRef(GenerationRef(self.execution_id, "generation-1"), f"attempt-{self.turn}")
            projector = CanonicalSemanticEventProjector(attempt=attempt, artifacts=self.artifacts,
                                                        payload_sanitizer=lambda t, p: p)
            sink = DurableEventSink(self.journal, attempt, projector)
            self.attempt, self.projector, self.sink = attempt, projector, sink
            self.boundary = DurableToolBoundary(attempt=attempt, projector=projector, sink=sink)
            return attempt.attempt_id

        def user(self, text: str) -> None:
            self.sink.append_projected(self.projector.project_user_message({"role": "user", "content": text}))

        def call(self, name: str, call_id: str, args: dict, iteration: int = 0):
            appended = self.sink({"type": "tool_call", "run_id": self.attempt.attempt_id, "iteration": iteration,
                                  "tool_name": name, "call_id": call_id, "arguments": args})
            return appended

        def start(self, appended, name: str, call_id: str, args: dict, iteration: int = 0):
            subject = DurableToolExecutionSubject(
                intent_cursor=appended.cursor,
                original_arguments_sha256=digest(args), effective_arguments_sha256=digest(args),
                approval_state=DurableToolApprovalState.APPROVED,
                approval_request_sha256="2" * 64, approval_receipt_sha256="3" * 64,
                route_kind=DurableToolRouteKind.NORMAL, route_manifest_sha256="4" * 64,
                terminal_handler_manifest_sha256="6" * 64,
                execution_fence=ExecutionFence(self.execution_id, "owner-1", 1))
            return self.boundary.authorize_execution(tool_name=name, call_id=call_id, iteration=iteration, subject=subject)

        def result(self, auth, value) -> None:
            self.boundary.persist_result(auth, value)

        def event(self, event_type: str, **fields) -> None:
            self.sink({"type": event_type, "run_id": self.attempt.attempt_id, **fields})

    def export(chat: Chat, name: str, chat_id: str) -> None:
        events = [e.to_dict() for e in chat.events()]
        envelope = {
            "schema": "openbox.handoff.source.v1",
            "producer": {"name": "unchain", "commit": PRODUCER_COMMIT,
                         "event_schema": "unchain.journal_event.v1",
                         "event_digest": "unchain.context.checkpoints.checkpoint_event_sha256"},
            "chat_id": chat_id,
            "execution_id": chat.execution_id,
            "binding": {"binding_id": "binding-" + chat_id, "revision": "rev-1"},
            "watermark": {"store_seq": events[-1]["store_seq"], "event_id": events[-1]["event_id"]},
            "events": [{"event": e, "event_sha256": checkpoint_event_sha256(e)} for e in events],
        }
        path = out / f"{name}.json"
        path.write_text(json.dumps(envelope, ensure_ascii=False, indent=2, sort_keys=True) + "\n")
        print(path, len(events))

    out.mkdir(parents=True, exist_ok=True)

    from unchain.persistence.sqlite_v2 import SQLiteContextV2Store
    import tempfile

    # Sample 1: tool exchange, user correction, Unknown outcome and recorded unfinished work.
    chat = Chat("execution-chat-a")
    rid = chat.begin()
    chat.event("run_started")
    chat.user("What version does config.toml declare?")
    args = {"path": "config.toml"}
    intent = chat.call("read_file", "call-1", args)
    auth = chat.start(intent, "read_file", "call-1", args)
    chat.result(auth, {"content": "version = \"1.2.0\"\napi_key = \"sk-live-0000-example\"\n"})
    chat.event("final_message", content="config.toml declares version 1.2.0.")
    chat.event("run_completed", status="completed")
    chat.begin()
    chat.event("run_started")
    chat.user("Correction: I meant the version in Cargo.lock, not config.toml.")
    args = {"path": "Cargo.lock"}
    intent = chat.call("read_file", "call-2", args)
    chat.start(intent, "read_file", "call-2", args)
    chat.event("run_cancelled", reason="user_stop")
    chat.begin()
    chat.event("run_started")
    chat.user("Please also update the changelog after checking.")
    args = {"path": "CHANGELOG.md", "content": "## 1.2.1"}
    chat.call("write_file", "call-3", args)
    chat.event("run_failed", error="host restarted before dispatch")
    export(chat, "chat-a", "chat-a")

    # Sample 2: plain multi-turn text only.
    chat = Chat("execution-chat-b")
    chat.begin()
    chat.event("run_started")
    chat.user("Summarize the release plan in one sentence.")
    chat.event("final_message", content="Ship 0.2.1 after the cold recovery checks pass.")
    chat.event("run_completed", status="completed")
    chat.begin()
    chat.event("run_started")
    chat.user("And who reviews it?")
    chat.event("final_message", content="Codex performs the independent acceptance.")
    chat.event("run_completed", status="completed")
    export(chat, "chat-b", "chat-b")

    # Sample 3: results above Unchain's 16,000-byte inline limit, which the
    # producer replaces with {preview, full_output_ref, content_bytes,
    # content_sha256}; the preview is the first 1,200 bytes of the canonical
    # JSON and may contain (or cut through) an opaque secret handle. Produced
    # through Unchain's real SQLite store.
    handle = {"schema": "unchain.opaque_secret_handle.v1", "handle_id": "vault-handle-0042",
              "label": "production db password", "scope": "chat-c"}
    with tempfile.TemporaryDirectory() as root:
        store = SQLiteContextV2Store(database_path=Path(root) / "journal.sqlite3",
                                     object_directory=Path(root) / "objects")
        chat = Chat("execution-chat-c", store.bind_execution("execution-chat-c"))
        chat.begin()
        chat.event("run_started")
        chat.user("Fetch the deployment config and the audit log.")
        # Handle near the beginning of the producer preview.
        args = {"name": "deploy"}
        intent = chat.call("get_config", "call-1", args)
        auth = chat.start(intent, "get_config", "call-1", args)
        chat.result(auth, {"credential_handle": handle, "padding": "p" * 17_000})
        # The 1,200-byte preview cut falls inside the handle object, after its
        # handle_id and label but before its schema key.
        lead = 1_200 - len('{"a":"') - len('","b":{"handle_id":"vault-handle-0042","label":"production db')
        args = {"since": "2026-12-01"}
        intent = chat.call("get_audit_log", "call-2", args)
        auth = chat.start(intent, "get_audit_log", "call-2", args)
        chat.result(auth, {"a": "x" * lead, "b": handle, "c": "q" * 17_000})
        chat.event("final_message", content="The config and the audit log are attached.")
        chat.event("run_completed", status="completed")
        export(chat, "chat-c", "chat-c")

    # Sample 4: a handle descriptor that a tool, the runtime or the model put
    # into *text*, in every place B0 forwards text, plus real-producer results
    # exactly at (16,000 bytes, inline) and just above (16,001, out of line)
    # the inline limit. One attempt per place so tests can select each alone.
    text_handle = json.dumps(handle, sort_keys=True)
    canonical = lambda value: json.dumps(value, ensure_ascii=False, sort_keys=True,
                                         separators=(",", ":")).encode("utf-8")

    def sized(n: int) -> dict:
        value = {"h": handle, "pad": ""}
        value["pad"] = "p" * (n - len(canonical(value)))
        assert len(canonical(value)) == n
        return value

    with tempfile.TemporaryDirectory() as root:
        store = SQLiteContextV2Store(database_path=Path(root) / "journal.sqlite3",
                                     object_directory=Path(root) / "objects")
        chat = Chat("execution-chat-d", store.bind_execution("execution-chat-d"))

        def tool_turn(prompt, name, args, result, terminal="completed", error=None, answer="Done."):
            chat.begin()
            chat.event("run_started")
            chat.user(prompt)
            call_id = f"call-{chat.turn}"
            intent = chat.call(name, call_id, args)
            auth = chat.start(intent, name, call_id, args)
            chat.result(auth, result)
            if terminal == "completed":
                chat.event("final_message", content=answer)
                chat.event("run_completed", status="completed")
            else:
                chat.event("run_failed", error=error)

        # attempt-1: handle text in tool arguments (never moved out of line).
        tool_turn("Store a note.", "save_note", {"note": text_handle}, {"ok": True})
        # attempt-2: handle text in an inline result string.
        tool_turn("Print the token.", "print_token", {}, {"stdout": "token=" + text_handle})
        # attempt-3: handle text in a string inside a list.
        tool_turn("List the lines.", "list_lines", {}, ["line", text_handle])
        # attempt-4: handle text in a termination reason.
        tool_turn("Look up the vault.", "vault_lookup", {}, {"ok": False}, terminal="failed",
                  error="vault lookup failed for " + text_handle)
        # attempt-5: an assistant message that names the handle (no schema text).
        tool_turn("Which credential?", "noop", {}, {"ok": True},
                  answer="Using handle vault-handle-0042 (production db password)")
        # attempt-6: a structured handle in a result of exactly 16,000 bytes (inline).
        tool_turn("Fetch the 16,000-byte record.", "fetch", {"n": 16000}, sized(16_000))
        # attempt-7: the same at 16,001 bytes (out of line).
        tool_turn("Fetch the 16,001-byte record.", "fetch", {"n": 16001}, sized(16_001))
        export(chat, "chat-d", "chat-d")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
