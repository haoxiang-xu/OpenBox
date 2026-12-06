"""Regenerate apps/openbox-host/src/goose_dev/fixtures/pupu_builder_store.json.

The Builder Agent documents used by the #522 S3 projection tests are produced by
PuPu's own code, not written by hand:
  1. the Kernel profile comes from PuPu's `skeleton_kernel_profiles.kernel_profiles()`;
  2. build_documents.mjs builds each document with PuPu's renderer modules (graph
     edits, value helpers, Kernel factory) the Builder panels call;
  3. save_documents.py saves each one through PuPu's `SkeletonResourceStore`, which
     validates it with the paired Unchain, and records the store's draft digest,
     diagnostics and preflight verdict.

Usage (python3 -I):
  generate_fixture.py <PuPu checkout> <PuPu python> <Unchain src> <file:// URL of the package.json whose node_modules to use> <out.json>
The PuPu checkout must be the commit named in the fixture (dev ddfebe31) and the
Unchain source its release-qa pair (4566816).
"""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
pupu, pupu_python, unchain_src, node_modules_parent, out = sys.argv[1:6]
pupu = Path(pupu).resolve()
server = pupu / "unchain_runtime/server"
recipes = pupu / "src/COMPONENTs/agents/pages/recipes_page"
git = lambda repo, *a: subprocess.run(["git", "-C", str(repo), *a], capture_output=True, text=True, check=True).stdout.strip()
profile = subprocess.run(
    [pupu_python, "-I", "-c",
     "import sys,json; sys.path[:0]=[sys.argv[1],sys.argv[2]]\n"
     "import skeleton_kernel_profiles as kp\n"
     "print(json.dumps([p for p in kp.kernel_profiles()['profiles'] if p['id']=='openai:gpt-4.1'][0]))",
     unchain_src, str(server)],
    capture_output=True, text=True, check=True).stdout
with tempfile.TemporaryDirectory() as tmp:
    (Path(tmp) / "profile.json").write_text(profile)
    docs = subprocess.run(
        ["node", "--no-warnings", "--import", "./register.mjs", "build_documents.mjs", str(recipes), str(Path(tmp) / "profile.json")],
        cwd=HERE, capture_output=True, text=True, check=True, env={"PATH": "/usr/bin:/bin:" + str(Path(subprocess.run(["which", "node"], capture_output=True, text=True).stdout.strip()).parent), "PUPU_NODE_MODULES_PARENT": node_modules_parent},
    ).stdout
    saved = subprocess.run([pupu_python, "-I", str(HERE / "save_documents.py"), str(server), unchain_src, str(Path(tmp) / "stores")], input=docs, capture_output=True, text=True, check=True).stdout
result = json.loads(saved)
result["provenance"] = {
    "producer": "PuPu renderer modules (build_documents.mjs) + PuPu SkeletonResourceStore (save_documents.py)",
    "pupu_commit": git(pupu, "rev-parse", "HEAD"),
    "pupu_dirty": bool(git(pupu, "status", "--porcelain")),
    "unchain_commit": git(Path(unchain_src).parent, "rev-parse", "HEAD"),
    "kernel_profile": json.loads(profile),
}
result.pop("pupu_store_module", None)
result.pop("unchain_module", None)
Path(out).write_text(json.dumps(result, sort_keys=True, ensure_ascii=False, indent=1) + "\n")
print(out)
