"""Command-line interface with stable JSON diagnostics."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import analyze
from .parser import UnsupportedSyntax


def _environment(values: list[str]) -> dict[str, str]:
    result: dict[str, str] = {}
    for value in values:
        if "=" not in value:
            raise ValueError(f"environment override must be KEY=VALUE: {value!r}")
        key, item = value.split("=", 1)
        if not key:
            raise ValueError("environment override key cannot be empty")
        result[key] = item
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit Python dependency declarations without installing packages")
    parser.add_argument("--project", type=Path, required=True, help="project directory or pyproject.toml")
    parser.add_argument("--constraints", type=Path, help="optional constraints file (default: constraints.txt)")
    parser.add_argument("--lock", type=Path, help="lock JSON (default: lock.json)")
    parser.add_argument("--env", action="append", default=[], metavar="KEY=VALUE", help="override marker environment; repeatable")
    parser.add_argument("--extra", action="append", default=[], help="activate a PEP 621 optional dependency group; repeatable")
    args = parser.parse_args(argv)
    try:
        findings, diagnostics = analyze(args.project, args.constraints, args.lock, _environment(args.env), set(args.extra))
    except UnsupportedSyntax as exc:
        result = {"diagnostics": [{"code": exc.code, "message": exc.message, "location": str(exc.source)}], "findings": []}
        print(json.dumps(result, sort_keys=True, separators=(",", ":")))
        return 2
    except (ValueError, OSError) as exc:
        result = {"diagnostics": [{"code": "invalid-input", "message": str(exc)}], "findings": []}
        print(json.dumps(result, sort_keys=True, separators=(",", ":")))
        return 2
    diagnostics_json = [
        {"code": item.code, "location": str(item.source), "message": item.message}
        for item in sorted(diagnostics, key=lambda d: (str(d.source), d.code, d.message))
    ]
    findings.sort(key=lambda item: (item["package"], item["code"], item["locations"], item["message"]))
    print(json.dumps({"diagnostics": diagnostics_json, "findings": findings}, sort_keys=True, separators=(",", ":")))
    return 2 if diagnostics else 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
