"""JSON command line interface."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import cast

from .analyzer import analyze
from .parser import discover


def main() -> int:
    parser = argparse.ArgumentParser(description="Statically analyze Python migration histories")
    parser.add_argument("directory", type=Path, help="directory containing migration Python files")
    args = parser.parse_args()
    root = args.directory.resolve()
    if not root.is_dir():
        parser.error(f"not a directory: {args.directory}")
    migrations, diagnostics = discover(root)
    print(json.dumps(analyze(migrations, diagnostics), sort_keys=True, separators=(",", ":")))
    findings = cast(list[dict[str, object]], analyze(migrations, diagnostics)["findings"])
    return 1 if any(item["severity"] == "error" for item in findings) else 0


if __name__ == "__main__":
    raise SystemExit(main())
