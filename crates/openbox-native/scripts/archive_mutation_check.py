"""Single-point mutations of the H18 archive Tool; each must fail a test.
Usage: python3 crates/openbox-native/scripts/archive_mutation_check.py
"""

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "src"
# Each entry: (file, description, old, new) or (file, description, [(old, new), ...]).
MUTATIONS = [
    ("archive_tool.rs", "expired vs out-of-scope not distinguished",
     "if issued.contains(&arguments.archive_id) {", "if true {"),
    ("archive_tool.rs", "late result after cancellation delivered",
     "    if cancel.is_cancelled() {\n        // A result", "    if false {\n        // A result"),
    ("archive_tool.rs", "unknown argument fields accepted",
     "#[serde(deny_unknown_fields)]\nstruct Arguments", "struct Arguments"),
    ("archive_tool.rs", "unknown source mapped to a generic error",
     'ContextError::UnknownSource => "source_out_of_scope"', 'ContextError::UnknownSource => "archive_unavailable"'),
    ("archive_tool.rs", "grant not replaced (old archive stays readable)",
     "    let mut policy = Policy::default();\n    if let Some(id) = archive_id {",
     "    if archive_id.is_none() { return; }\n    let mut policy = Policy::default();\n    if let Some(id) = archive_id {"),
    ("lib.rs", "reader accepted without an archive snapshot",
     "            if snapshot.is_none() {", "            if false {"),
    ("lib.rs", "per-run read bound dropped",
     "if evidence.archive_reads.len() >= archive_tool::MAX_READS_PER_RUN {", "if false {"),
    ("lib.rs", "repeated call ID accepted for reads",
     "            if !context::settled(\n", "            if false && !context::settled(\n"),
    ("lib.rs", "settled read not kept in the transcript",
     "            // The read exchange is settled; keep it if a later step fails.\n            evidence.transcript = transcript.clone();\n",
     ""),
    ("lib.rs", "reader definition not counted in the budget (review X1)", [
        ("(messages, estimate, archive) = self.plan(&transcript, both, true)?;",
         "(messages, estimate, archive) = self.plan(&transcript, sha_overhead, true)?;"),
        ("overhead: both,", "overhead: sha_overhead,"),
    ]),
    ("lib.rs", "cancelled lookup not recorded (review X2)",
     "            evidence.archive_reads.push(record);\n            Err(RunError::Cancelled)",
     "            Err(RunError::Cancelled)"),
    ("lib.rs", "issued archives not remembered, expired reported as out of scope (review X6)",
     "                        issued.push(id.clone());", ""),
    ("lib.rs", "read call ID length unbounded (review X3)",
     "            if call.call_id.is_empty() || call.call_id.len() > 256 {",
     "            if call.call_id.is_empty() {"),
    ("archive_tool.rs", "page appended without a budget check (review M1)",
     "Ok((content, _, _)) if !fits(&content.to_string()) => {",
     "Ok((content, _, _)) if false && !fits(&content.to_string()) => {"),
    ("lib.rs", "reader offered without reserving a worst-case read exchange (review M1b)",
     "let offer = self.plan(&worst, both, true).is_ok();", "let offer = true;"),
    ("lib.rs", "oversized read proposals accepted (review S9)",
     "return Err(RunError::ModelOutput(\"archive read proposal too large\"));", "{}"),
    ("lib.rs", "read proposal measured in raw bytes, not by the budget estimator (review M1c)",
     "if !openbox_context::cost_within(&proposal, &context::read_reserve())? {",
     "if response.first_text().unwrap_or_default().len() > 512\n                || call.fn_arguments.to_string().len() > 512\n            {"),
    ("context.rs", "marker still names a withdrawn reader",
     "if message[\"role\"] == \"user\" && text.starts_with(MARKER)",
     "if false && message[\"role\"] == \"user\" && text.starts_with(MARKER)"),
    ("lib.rs", "read proposal not checked for next-turn admissibility (review M5)",
     "if !admissible(&[transcript.as_slice(), &proposal[1..]].concat()) {",
     "if false && !admissible(&[transcript.as_slice(), &proposal[1..]].concat()) {"),
]


def main() -> int:
    survivors = 0
    for entry in MUTATIONS:
        name, desc = entry[0], entry[1]
        pairs = entry[2] if len(entry) == 3 else [(entry[2], entry[3])]
        path = ROOT / name
        original = path.read_text()
        mutated = original
        for old, new in pairs:
            if mutated.count(old) != 1:
                print(f"pattern not found exactly once: {desc}", file=sys.stderr)
                return 2
            mutated = mutated.replace(old, new)
        try:
            path.write_text(mutated)
            run = subprocess.run(
                ["cargo", "test", "-q", "--locked", "-j", "4", "-p", "openbox-native",
                 "--lib", "--test", "archive_tool", "--test", "context_chain",
                 "--test", "ollama_roundtrip", "--", "--test-threads=1"],
                capture_output=True, text=True,
            )
        finally:
            path.write_text(original)
        if "error[" in run.stderr:
            print(f"does not compile: {desc}", file=sys.stderr)
            return 2
        caught = run.returncode != 0
        survivors += not caught
        print(f"{'caught' if caught else 'SURVIVED'}  {desc}")
    print(f"{len(MUTATIONS) - survivors}/{len(MUTATIONS)} caught")
    return 1 if survivors else 0


if __name__ == "__main__":
    raise SystemExit(main())
