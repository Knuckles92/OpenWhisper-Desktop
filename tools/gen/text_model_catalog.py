"""Extract the Python checkout's reviewed text model routes without importing the app.

Set OW_QT_SOURCE to the checkout and run python tools/gen/text_model_catalog.py.
Use --check to compare the working tree with the Rust data file.
"""

from __future__ import annotations

import argparse
import ast
import json
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "crates/ow-ai/src/llm/data/text_model_catalog.json"


def render(checkout: Path) -> str:
    source = checkout / "services/ai/text_model_catalog.py"
    tree = ast.parse(source.read_text(encoding="utf-8"))
    tables = {
        node.targets[0].id: ast.literal_eval(node.value)
        for node in tree.body
        if isinstance(node, ast.Assign)
        and isinstance(node.targets[0], ast.Name)
        and node.targets[0].id in {"_ROUTES", "_CAPABILITIES"}
    }
    catalog = {}
    for kind, protocols in tables["_ROUTES"].items():
        entries = catalog.setdefault(kind, {})
        for protocol, models in protocols.items():
            for model in models:
                capabilities = tables["_CAPABILITIES"].get(kind, {}).get(model, {})
                # The first route wins in Python. pi_compat describes the JS SDK only.
                fields = {k: v for k, v in capabilities.items() if k != "pi_compat"}
                entries.setdefault(model, {"protocol": protocol, **fields})
    return json.dumps(catalog, indent=2, sort_keys=True) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--checkout", type=Path, default=os.getenv("OW_QT_SOURCE", r"D:\coding\whisper_local"))
    args = parser.parse_args()
    text = render(args.checkout)
    if args.check:
        if not OUTPUT.is_file() or OUTPUT.read_text(encoding="utf-8") != text:
            print(f"{OUTPUT.relative_to(ROOT)} is out of date")
            return 1
        print(f"{OUTPUT.relative_to(ROOT)} is up to date")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_bytes(text.encode("utf-8"))
    print(f"wrote {OUTPUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
