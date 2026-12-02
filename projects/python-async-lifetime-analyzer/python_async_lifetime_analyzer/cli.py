"""Command line interface for async lifetime analysis."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import analyze_source


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Find likely Python asyncio task lifetime leaks.")
    parser.add_argument("path", help="Python source file to analyze")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--fail-on", choices=("error", "warning", "info", "never"), default="never")
    parser.add_argument("--severity", action="append", default=[], metavar="CODE=LEVEL",
                        help="Override severity for a finding code")
    args = parser.parse_args(argv)
    overrides: dict[str, str] = {}
    for value in args.severity:
        if "=" not in value:
            parser.error("--severity must be CODE=LEVEL")
        code, level = value.split("=", 1)
        if level not in {"error", "warning", "info"}:
            parser.error("severity level must be error, warning, or info")
        overrides[code] = level
    path = Path(args.path)
    try:
        analysis = analyze_source(path.read_text(encoding="utf-8"), str(path), overrides)
    except (OSError, SyntaxError, UnicodeError) as exc:
        print(f"python-async-lifetime-analyzer: {exc}", file=sys.stderr)
        return 2
    if args.format == "json":
        print(json.dumps({"file": str(path), "findings": [f.to_dict() for f in analysis.findings],
                          "functions": [{"name": fn["name"],
                              "span": {"line": fn["span"].line, "column": fn["span"].column,
                                       "end_line": fn["span"].end_line,
                                       "end_column": fn["span"].end_column},
                              "cfg_blocks": fn["cfg_blocks"],
                              "tasks": [{"id": t["id"], "status": t["status"],
                                         "span": {"line": t["span"].line,
                                                  "column": t["span"].column,
                                                  "end_line": t["span"].end_line,
                                                  "end_column": t["span"].end_column}}
                                        for t in fn["tasks"]]}
                              for fn in analysis.functions]}, sort_keys=True))
    else:
        for finding in analysis.findings:
            s = finding.span
            print(f"{path}:{s.line}:{s.column}: {finding.severity}: [{finding.code}] {finding.message}")
        if not analysis.findings:
            print(f"{path}: no async lifetime findings")
    levels = {"info": 1, "warning": 2, "error": 3}
    threshold = levels.get(args.fail_on, 99)
    return int(any(levels[f.severity] >= threshold for f in analysis.findings)) if args.fail_on != "never" else 0


if __name__ == "__main__":
    raise SystemExit(main())
