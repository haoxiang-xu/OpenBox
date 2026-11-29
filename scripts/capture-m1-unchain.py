"""Capture native M1 reference cases from the pinned Unchain Tool.invoke."""
import hashlib
from importlib import import_module
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

SOURCE = "9af29599b4e93f36eb2b93fefd1abb51907dfff9"
MANIFEST = "sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b"
CASES = (
    ("ascii", '{"text":"abc"}', None),
    ("unicode", '{"text":"工具 🧰"}', None),
    ("empty", '{"text":""}', None),
    ("embedded_nul", r'{"text":"a\u0000b"}', None),
    ("wrong_type", '{"text":123}', "text must be a string"),
    ("missing_text", "{}", "missing 1 required positional argument: 'text'"),
    ("unknown_field", '{"text":"abc","extra":true}', "unexpected keyword argument 'extra'"),
    ("bad_json", '{"text":', "Expecting value"),
    ("wrong_shape", '["abc"]', "argument after ** must be a mapping, not list"),
)


def sha256_text(text: str) -> str:
    if not isinstance(text, str):
        raise TypeError("text must be a string")
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def capture(source_root: Path) -> dict:
    sys.path.insert(0, str(source_root))
    import unchain
    from unchain.runtime import runtime_protocol
    tool_module = import_module("unchain.tools.tool")

    for module, expected in (
        (unchain, "unchain/__init__.py"),
        (runtime_protocol, "unchain/runtime/runtime_protocol.py"),
        (tool_module, "unchain/tools/tool.py"),
    ):
        origin = Path(module.__file__).resolve()
        if origin != source_root / expected:
            raise RuntimeError(f"Wrong origin for {module.__name__}: {origin}")
        print(f"{module.__name__}: {origin}", file=sys.stderr)

    manifest = runtime_protocol.runtime_protocol_manifest()
    parsed = runtime_protocol.RuntimeProtocolManifest.from_dict(manifest)
    if parsed.manifest_digest != MANIFEST:
        raise RuntimeError(f"Unexpected runtime manifest: {parsed.manifest_digest}")
    print(json.dumps(manifest, ensure_ascii=False, sort_keys=True), file=sys.stderr)

    tool = tool_module.Tool.from_callable(sha256_text)
    results = []
    for name, arguments, expected_error in CASES:
        outcome = tool.invoke({"arguments": arguments})
        if outcome.created_by != "tool.sha256_text" or outcome.delta is not None:
            raise RuntimeError(f"Unexpected Unchain outcome envelope for {name}")
        value = outcome.value
        if expected_error is None:
            if not isinstance(value, str):
                raise RuntimeError(f"Expected an Unchain digest for {name}: {value!r}")
            result = {"digest": value}
        else:
            if (
                not isinstance(value, dict)
                or set(value) != {"error", "tool"}
                or value["tool"] != "sha256_text"
                or not isinstance(value["error"], str)
                or expected_error not in value["error"]
            ):
                raise RuntimeError(f"Unexpected Unchain error for {name}: {value!r}")
            print(f"{name}: {value['error']}", file=sys.stderr)
            result = {"error": "invalid_input"}
        results.append({"name": name, "arguments": arguments, "expected": result})
    return {
        "python_source": SOURCE,
        "manifest_digest": parsed.manifest_digest,
        "cases": results,
    }


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python -I scripts/capture-m1-unchain.py <Unchain repo>")
    archive = subprocess.run(
        ["git", "-C", sys.argv[1], "archive", SOURCE, "src/unchain"],
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    with tempfile.TemporaryDirectory(prefix="openbox-m1-unchain-") as temp:
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as source_tree:
            source_tree.extractall(temp, filter="data")
        source_root = Path(temp).resolve() / "src"
        result = capture(source_root)
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
