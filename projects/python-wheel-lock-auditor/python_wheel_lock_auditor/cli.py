"""Command line interface; reads local data only and never resolves or installs packages."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from .core import InputError, audit, parse_lock, parse_target


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit lock constraints and wheel tags offline")
    parser.add_argument("--lock", required=True, type=Path, help="bounded JSON or TOML lock document")
    parser.add_argument("--target", required=True, action="append", metavar="SPEC",
                        help="NAME,python_version=3.12,implementation=cp,abi=cp312,platform=manylinux_2_17_x86_64")
    args = parser.parse_args(argv)
    try:
        report: dict[str, Any] = audit(parse_lock(args.lock), [parse_target(value) for value in args.target])
    except InputError as exc:
        report = {"diagnostics": [{"code": exc.code, "location": exc.location, "message": exc.message}], "targets": []}
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 2
    except (OSError, ValueError) as exc:
        report = {"diagnostics": [{"code": "invalid-input", "message": str(exc)}], "targets": []}
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 2
    print(json.dumps(report, sort_keys=True, separators=(",", ":")))
    return 1 if any(not target["summary"]["compatible"] for target in report["targets"]) else 0


if __name__ == "__main__":
    sys.exit(main())
