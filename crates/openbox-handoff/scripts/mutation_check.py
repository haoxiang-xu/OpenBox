"""Single-point mutation check for crates/openbox-handoff/src/lib.rs.

Each mutation removes or weakens one validation; the projection test suite
must fail for every one of them. The source file is restored after each run.
Usage: python3 crates/openbox-handoff/scripts/mutation_check.py
"""

import subprocess
import sys
from pathlib import Path

LIB = Path(__file__).resolve().parents[1] / "src" / "lib.rs"

# (id, description, old, new). The numbering follows the PR 8 acceptance
# review where a mutation corresponds to one of its items.
MUTATIONS = [
    ("0", "result-side secret handles not withheld",
     'let visible = withhold_secrets(&p.result, result_seq, "result", &mut withheld);',
     "let visible = p.result.clone();"),
    ("1", "tool_result tool_name not compared",
     "if call.tool_name != p.tool_name || call.result.is_some() {", "if call.result.is_some() {"),
    ("2", "duplicate tool_result accepted",
     "if call.tool_name != p.tool_name || call.result.is_some() {", "if call.tool_name != p.tool_name {"),
    ("3a", "tool.started tool_name not compared",
     "if call.tool_name != p.tool_name || call.started || call.result.is_some() {",
     "if call.started || call.result.is_some() {"),
    ("3b", "duplicate tool.started accepted",
     "if call.tool_name != p.tool_name || call.started || call.result.is_some() {",
     "if call.tool_name != p.tool_name || call.result.is_some() {"),
    ("3c", "tool.started after result accepted",
     "if call.tool_name != p.tool_name || call.started || call.result.is_some() {",
     "if call.tool_name != p.tool_name || call.started {"),
    ("4", "events after a run's terminal accepted (incl. a second terminal)",
     "if terminals.contains_key(&ev.attempt_id) {", "if false {"),
    ("5", "workflow fields accepted", "if WORKFLOW_FIELDS.contains(&key.as_str()) {", "if false {"),
    ("6", "lifecycle field allow-list dropped", "if !SAFE_LIFECYCLE_FIELDS.contains(&key.as_str()) {", "if false {"),
    ("7a", "full_output_ref kind not checked", 'if p.full_output_ref.kind != "artifact"', 'if false'),
    ("7b", "out-of-line wrapper not bound to the result digest",
     '|| wrapper["content_sha256"].as_str() != Some(p.result_sha256.as_str())', "|| false"),
    ("P2a", "producer out-of-line wrapper forwarded as an inline result (Codex P2)",
     "if p.result_bytes <= MAX_INLINE_RESULT_BYTES {", "if true {"),
    ("P2b", "out-of-line result reported as complete (Codex P2)",
     "                        false,\n                        false,\n", "                        false,\n                        true,\n"),
    ("P2c", "out-of-line wrapper reference not compared",
     '|| &wrapper["full_output_ref"] != raw_ref', "|| false"),
    ("8", "message size limit dropped", "if text.len() > MAX_MESSAGE_BYTES {", "if false {"),
    ("9", "result truncation limit dropped",
     "bounded(&full, MAX_RESULT_BYTES)", "bounded(&full, usize::MAX)"),
    ("9b", "argument truncation limit dropped",
     "bounded(&args, MAX_ARGUMENT_BYTES)", "bounded(&args, usize::MAX)"),
    ("9c", "reason truncation limit dropped",
     "bounded(&label, MAX_REASON_BYTES)", "bounded(&label, usize::MAX)"),
    ("10", "duplicate tool_call accepted", "if calls.contains_key(&key) {", "if false {"),
    ("11", "tool identifiers not checked",
     "if !identifier(&p.call_id) || !identifier(&p.tool_name) {", "if false {"),
    ("12", "event/attempt identifiers not checked",
     "if !identifier(&ev.event_id) || !identifier(&ev.attempt.attempt_id) {", "if false {"),
    ("12b", "duplicate event_id accepted", "if !event_ids.insert(ev.event_id.clone()) {",
     "if !event_ids.insert(ev.event_id.clone()) && false {"),
    ("13", "user role not checked",
     'if p.message.role != "user" || p.run_id != ev.attempt_id {', "if false {"),
    ("14", "content_bytes not compared",
     "|| bytes.len() as u64 != p.content_bytes", "|| false"),
    ("15", "final_message extra fields accepted",
     'if !matches!(k.as_str(), "run_id" | "content" | "iteration") {', "if false {"),
    ("17", "producer event schema/digest not checked",
     "if p.event_schema != EVENT_SCHEMA || p.event_digest != EVENT_DIGEST {", "if false {"),
    ("18", "watermark event_id not compared",
     "|| envelope.watermark.event_id != last.event_id {", "{"),
    ("21", "budget upper bound dropped",
     "if req.budget_bytes == 0 || req.budget_bytes > MAX_BUDGET_BYTES {", "if req.budget_bytes == 0 {"),
    ("23", "attachment_refs accepted",
     "if p.attachments.is_some() || p.attachment_refs.is_some() {", "if p.attachments.is_some() {"),
    ("M1", "record text not JSON-encoded",
     "        record_literal(&item.text)\n", "        item.text.clone()\n"),
    ("M2", "run_completed treated as success regardless of status",
     'let succeeded = k == "run_completed"\n                        && map',
     'let succeeded = k == "run_completed"\n                        || map'),
    ("N2", "result_projection accepted as schema-level field",
     'if ev.payload.get("result_projection").is_some() {', "if false {"),
    ("C1", "selection digest over all carried events",
     "let event_digests: Vec<&[u8]> = selected.iter()", "let event_digests: Vec<&[u8]> = src.events.iter()"),
    ("C2", "secret handles inside arrays not withheld",
     'Value::Array(items) => Value::Array(\n            items\n                .iter()\n                .enumerate()\n                .map(|(i, v)| withhold_secrets(v, seq, &format!("{path}[{i}]"), out))\n                .collect(),\n        ),',
     "Value::Array(items) => Value::Array(items.clone()),"),
    ("C3a", "attempt_ref version not checked",
     '|| ev.attempt.schema != "unchain.attempt_ref.v1"', "|| false"),
    ("C3b", "generation_ref version not checked",
     '|| ev.attempt.generation.schema != "unchain.generation_ref.v1"', "|| false"),
    ("C4a", "line-breaking/bidi characters left raw in records",
     "        if line_or_bidi(c) {\n            out.push_str", "        if false {\n            out.push_str"),
    ("C4b", "identifiers accept line-breaking/bidi characters",
     "c.is_control() || line_or_bidi(c)", "c.is_control()"),
    ("N10", "status compared case-sensitively",
     's.trim().to_lowercase() == "completed"', 's == "completed"'),
    ("N12a", "carried event count unbounded",
     "|| envelope.events.len() > MAX_EVENTS {", "{"),
    ("N12b", "identifier length unbounded", "&& s.len() <= 256", ""),
    ("N12c", "over_budget off by one",
     "if wire_bytes.len() as u64 > req.budget_bytes {", "if wire_bytes.len() as u64 >= req.budget_bytes {"),
    ("R1a", "handle mark not checked in forwarded text before clipping",
     "    if text.contains(SECRET_HANDLE_MARK) {\n        return Err(ProjectionError::at(\n            \"secret_handle_in_text\",\n            seq,",
     "    if false {\n        return Err(ProjectionError::at(\n            \"secret_handle_in_text\",\n            seq,"),
    ("R1b", "tool result text not checked for the handle mark",
     "no_handle_text(&full, result_seq, \"tool result\")?;", ""),
    ("R1c", "tool arguments not checked for the handle mark",
     "no_handle_text(&args, call.call_seq, \"tool arguments\")?;", ""),
    ("R1d", "termination reason not checked for the handle mark",
     "no_handle_text(&label, seq, \"termination reason\")?;", ""),
    ("M2b", "inline boundary off by one (16,000 bytes treated as out of line)",
     "if p.result_bytes <= MAX_INLINE_RESULT_BYTES {", "if p.result_bytes < MAX_INLINE_RESULT_BYTES {"),
    ("N13", "result reference not checked against the event's resource_refs",
     "if !ev.resource_refs.iter().any(|r| r == raw_ref) {", "if false {"),
    ("N13b", "wrapper reference not compared as a whole object",
     '|| &wrapper["full_output_ref"] != raw_ref', '|| wrapper["full_output_ref"]["id"] != raw_ref["id"]'),
]


def main() -> int:
    original = LIB.read_text()
    survivors = []
    try:
        for mid, desc, old, new in MUTATIONS:
            if original.count(old) != 1:
                print(f"{mid}: pattern not found exactly once", file=sys.stderr)
                return 2
            LIB.write_text(original.replace(old, new))
            run = subprocess.run(
                ["cargo", "test", "-q", "-p", "openbox-handoff", "--test", "projection"],
                capture_output=True, text=True,
            )
            if "error[" in run.stderr:
                print(f"{mid}: does not compile", file=sys.stderr)
                return 2
            caught = run.returncode != 0
            print(f"{mid:>4} {'caught' if caught else 'SURVIVED'}  {desc}")
            if not caught:
                survivors.append(mid)
    finally:
        LIB.write_text(original)
    print(f"{len(MUTATIONS) - len(survivors)}/{len(MUTATIONS)} caught")
    return 1 if survivors else 0


if __name__ == "__main__":
    raise SystemExit(main())
