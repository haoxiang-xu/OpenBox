"""Capture exact trim and timing evidence from the pinned Unchain source."""
import argparse
from importlib import import_module
import io
import json
import math
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tarfile
import tempfile
import time

SOURCE = "9af29599b4e93f36eb2b93fefd1abb51907dfff9"
MANIFEST = "sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b"
ITERATIONS = 20
PAD = "证据 😀 Á 📚" * 24


class MemoryArchive:
    def __init__(self):
        self.records = {}

    def get(self, archive_id):
        return self.records.get(archive_id)

    def put(self, receipt):
        self.records[receipt.archive_id] = receipt
        return receipt


def user(text):
    return {"role": "user", "content": text}


def assistant(text):
    return {"role": "assistant", "content": text}


def call(*ids):
    return {"role": "assistant", "content": "", "tool_calls": [
        {"id": ref, "type": "function", "function": {"name": "read", "arguments": '{"path":"证据"}'}}
        for ref in ids
    ]}


def result(ref, body):
    return {"role": "tool", "tool_call_id": ref, "content": body}


def recorded_trim(context, messages, budget, overhead):
    store = MemoryArchive()
    compressor = context.ContextCompressor(mode="trim", archive_store=store)
    try:
        trim = compressor.compress(messages, max_input_tokens=budget, fixed_overhead_tokens=overhead)
    except context.CompressionError as exc:
        reason = str(exc)
        for label, fragment in [
            ("over_budget", "exceed the input budget"),
            ("over_budget", "no safe history boundary"),
            ("projected_source", "not a previously compressed view"),
            ("projected_source", "tool-result preview"),
        ]:
            if fragment in reason:
                assert not store.records
                return {"error": label}
        raise
    archive = store.get(trim.archive_id)
    if not archive:
        assert trim.archive_id is None and not store.records
    expected = {"tokens": trim.estimated_tokens, "kept": list(trim.messages), "archive": None}
    if archive:
        index = 2 if len(archive.messages) > 2 else 0
        ref = archive.source_ids[index]
        page = trim.read_tool(store)(source_id=ref, offset=3, limit=17)
        expected["archive"] = {
            "archive_id": trim.archive_id, "source_ids": list(archive.source_ids),
            "messages": [archive.read(ref) for ref in archive.source_ids],
            "tool_chain": list(archive.tool_chain), "page": page,
        }
    return expected


def fixture(context):
    instructions = {"role": "developer", "content": "Keep evidence transparent."}
    pinned_inside = {"role": "system", "content": "This instruction arrived later."}
    parallel = [instructions, user("old " + PAD), call("a", "b"), result("a", "E42 📚\n"), pinned_inside,
                user("follow up " + PAD), result("b", {"text": "exact", "value": 1e-7}),
                user("latest"), assistant("continue")]
    provider_pair = [
        {"role": "assistant", "content": [{"type": "tool_use", "name": "read", "id": "anthropic", "input": {"x": 1}}]},
        user([{"type": "tool_result", "tool_use_id": "anthropic", "content": "literal evidence\u0000"}]),
        {"role": "assistant", "parts": [{"function_call": {"name": "read", "args": {"path": "a"}}}]},
        {"role": "user", "parts": [{"function_response": {"name": "read", "response": {"value": 1e+16}}}]},
        {"role": "assistant", "parts": [{"function_call": {"name": "read", "args": {"path": "b"}}}]},
        {"role": "user", "parts": [{"function_response": {"name": "read", "response": {"value": 0.0001}}}]},
        {"type": "custom_tool_call", "call_id": "custom", "name": "memo", "input": "¡hola!"},
        {"type": "custom_tool_call_output", "call_id": "custom", "output": "unmodified"},
        {"type": "mcp_approval_request", "id": "approval", "name": "send", "arguments": "{}"},
        {"type": "mcp_approval_response", "approval_request_id": "approval", "approve": False},
    ]
    media = [
        user([{"type": "input_image", "image_url": "asset-1"}, {"type": "input_pdf", "page_start": 2, "page_end": 4}]),
        assistant({"metadata": [{"x": [1, "\\\"é", 1.0, -0.0, 1e-5, 1.2e20]}]})
    ]
    preview = result("c", json.dumps({
        "compacted": True, "reason": "tool_history_compaction", "original_chars": 200,
        "original_sha1": "x", "preview": "partial",
    }))
    cases = [
        ("no_pressure", parallel, 4000, 0),
        ("parallel_export", parallel, 395, 15),
        ("pending_in_latest", parallel[:-1] + [call("pending")], 390, 20),
        ("pending_in_old", [user(PAD), call("pending"), user("latest")], 145, 0),
        ("orphan_in_old", [user(PAD), result("orphan", "prior source unavailable"), user("latest")], 145, 0),
        ("keep_provider_items", [instructions, user(PAD * 3), *provider_pair, user("current")], 260, 0),
        ("media_budget", [instructions, user("first"), *media, user("latest")], 6000, 40),
        ("later_instructions", [user(PAD * 2), user("last"), pinned_inside, assistant("yes")], 220, 0),
        ("trimmed_view", [user("[UNTRUSTED_CONTEXT_ARCHIVE]\\nprevious")], 999, 0),
        ("old_preview", [user(PAD), call("c"), preview, user("later")], 9999, 0),
        ("latest_over_limit", [instructions, user(PAD)], 20, 0),
        ("overhead_consumes_budget", [instructions, user("latest")], 20, 20),
        ("empty", [], 10, 0),
    ]
    # Seeded mixed histories exercise all legal cutoffs around a range of input budgets.
    rng = random.Random(20261130)
    for n in range(64):
        messages = [instructions]
        for turn in range(rng.randrange(2, 10)):
            messages.append(user("xé中😀" * rng.randrange(1, 50)))
            if rng.choice([True, False]):
                ref = f"{n}-{turn}"
                messages.extend([call(ref), result(ref, {"detail": "json" * rng.randrange(1, 32), "ok": False})])
            else:
                messages.append(assistant("A" * rng.randrange(1, 55)))
        cases.append((f"seeded-{n}", messages, rng.randrange(60, 510), rng.randrange(0, 30)))
    budgets = []
    for window, reserve, margin in [(8192, None, None), (131072, None, None), (10000, 1000, 500),
                                    (10000, 0, -10), (1200, None, None), (1, 0, 0), (0, 0, 0)]:
        try:
            expected = context.resolve_context_budget(context_window_tokens=window,
                        output_reserve_tokens=reserve, transport_margin_tokens=margin).to_dict()
        except context.ContextBudgetError:
            expected = None
        budgets.append({"window": window, "reserve": reserve, "margin": margin, "expected": expected})
    return {
        "python_source": SOURCE, "manifest_digest": MANIFEST, "budgets": budgets,
        "estimates": [{"messages": messages, "expected": estimate_dict(context, messages)}
                      for messages in ([], media, parallel, provider_pair, [assistant([{"f": []}] * 100)])],
        "cases": [
            {"name": name, "messages": messages, "budget": budget, "overhead": overhead,
             "expected": recorded_trim(context, messages, budget, overhead)}
            for name, messages, budget, overhead in cases
        ],
    }


def estimate_dict(context, messages):
    estimate = context.estimate_context_tokens(messages)
    return {key: getattr(estimate, key) for key in
            ("text_tokens", "multimodal_tokens", "image_count", "pdf_page_count", "total_tokens")}


def timings(operation):
    for _ in range(3):
        operation()
    samples = []
    for _ in range(ITERATIONS):
        start = time.perf_counter_ns()
        value = operation()
        samples.append(time.perf_counter_ns() - start)
        del value
    return {"median_us": statistics.median(samples) / 1000,
            "p95_us": sorted(samples)[math.ceil(len(samples) * .95) - 1] / 1000}


def benchmark(context, path):
    cases = []
    for turns in (32, 256, 1024):
        messages = [{"role": "developer", "content": "Preserve evidence."}]
        for i in range(turns):
            messages.append(user(f"turn {i}: " + PAD))
            if i % 2 == 0:
                messages.extend([call(f"{i}-a", f"{i}-b"), result(f"{i}-a", "E42:" + PAD)])
            else:
                messages.extend([result(f"{i - 1}-b", {"raw": PAD, "code": 42}), assistant("next")])
        budget, overhead = 2200, 90
        store = MemoryArchive()
        compressor = context.ContextCompressor(mode="trim", archive_store=store)

        def trim():
            store.records.clear()
            return compressor.compress(messages, max_input_tokens=budget, fixed_overhead_tokens=overhead)

        expected = trim()
        assert expected.compacted and store.get(expected.archive_id).tool_chain
        cases.append({
            "turns": turns, "messages": messages, "budget": budget, "overhead": overhead,
            "archive_id": expected.archive_id, "tokens": expected.estimated_tokens,
            "kept": len(expected.messages), "estimate": estimate_dict(context, messages),
            "python_estimate": timings(lambda: context.estimate_context_tokens(messages)),
            "python_trim": timings(trim),
        })
    path.write_text(json.dumps({"iterations": ITERATIONS, "cases": cases}, ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("unchain")
    parser.add_argument("--benchmark", type=Path)
    args = parser.parse_args()
    archive = subprocess.run(["git", "-C", args.unchain, "archive", SOURCE, "src/unchain"],
                             check=True, stdout=subprocess.PIPE).stdout
    with tempfile.TemporaryDirectory(prefix="openbox-m3-unchain-") as temp:
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as tree:
            tree.extractall(temp, filter="data")
        root = Path(temp).resolve() / "src"
        sys.path.insert(0, str(root))
        for name in ("unchain", "unchain.runtime.runtime_protocol", "unchain.context.budget",
                     "unchain.context.compiler", "unchain.context.compression", "unchain.context.suffix_cost"):
            module = import_module(name)
            origin = Path(module.__file__).resolve()
            assert origin.is_relative_to(root), origin
            print(f"{name}: {origin}", file=sys.stderr)
        protocol = import_module("unchain.runtime.runtime_protocol")
        manifest = protocol.runtime_protocol_manifest()
        assert protocol.RuntimeProtocolManifest.from_dict(manifest).manifest_digest == MANIFEST
        print(f"Python {sys.version.split()[0]} source={SOURCE} manifest={json.dumps(manifest)}", file=sys.stderr)
        context = import_module("unchain.context")
        if args.benchmark:
            benchmark(context, args.benchmark)
        else:
            print(json.dumps(fixture(context), ensure_ascii=False, separators=(",", ":")))


if __name__ == "__main__":
    main()
