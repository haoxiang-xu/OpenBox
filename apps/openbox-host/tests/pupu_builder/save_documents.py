"""Save each document through PuPu's own SkeletonResourceStore and record what the
store answered (draft digest, diagnostics, preflight). Run with PuPu's Python and the
paired Unchain source on sys.path:
  python -I save_documents.py <pupu server dir> <unchain src dir> <store dir> < documents.json
"""
import json
import pathlib
import sys

server, unchain_src, store_dir = sys.argv[1:4]
sys.path[:0] = [unchain_src, server]
import skeleton_resource_store as s  # noqa: E402
import unchain  # noqa: E402

docs = json.load(sys.stdin)
out = {"pupu_store_module": s.__file__, "unchain_module": unchain.__file__, "results": {}}
for variant, doc in docs.items():
    store = s.SkeletonResourceStore(pathlib.Path(store_dir) / variant)
    entry = {}
    try:
        saved = store.save_draft(doc)
        entry["saved"] = True
        entry["draft_digest"] = saved["draft_digest"]
        entry["diagnostics"] = saved["diagnostics"]
        entry["document"] = saved["document"]
        try:
            pre = store.preflight(doc["id"])
            entry["preflight"] = {"ok": pre.get("ok"), "definition_digest": pre.get("definition_digest")}
        except Exception as e:  # the store's own refusal
            entry["preflight"] = {"ok": False, "code": getattr(e, "code", type(e).__name__), "path": list(getattr(e, "path", ()) or ()), "message": str(e)}
    except Exception as e:
        entry = {"saved": False, "code": getattr(e, "code", type(e).__name__), "path": list(getattr(e, "path", ()) or ()), "message": str(e)}
    out["results"][variant] = entry
print(json.dumps(out, sort_keys=True, ensure_ascii=False, indent=1))
