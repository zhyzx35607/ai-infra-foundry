"""Command line interface for the taint auditor."""
from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Find Python source-to-sink taint flows")
    parser.add_argument("path", help="Python file or directory to inspect")
    parser.add_argument("--policy", help="version-1 JSON policy file")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--max-depth", type=int, default=12)
    parser.add_argument("--max-steps", type=int, default=10000)
    parser.add_argument("--severity", choices=("critical", "high", "medium", "low"), help="report findings at this severity or higher")
    args = parser.parse_args(argv)
    if args.max_depth < 1 or args.max_steps < 1:
        parser.error("--max-depth and --max-steps must be positive")
    try:
        result = analyze_path(args.path, args.policy, args.max_depth, args.max_steps)
    except ValueError as exc:
        parser.error(str(exc))
    ranks = {"critical": 0, "high": 1, "medium": 2, "low": 3}
    findings = result["findings"]
    if args.severity:
        findings = [finding for finding in findings if ranks[finding.get("severity", "high")] <= ranks[args.severity]]
    result["findings"] = findings
    if args.format == "json":
        print(json.dumps(result, sort_keys=True))
    else:
        for finding in result["findings"]:
            src, sink = finding["source_location"], finding["sink_location"]
            print(f"{sink['file']}:{sink['line']}:{sink['column']}: {finding['source']} -> {finding['sink']} ({finding['severity']}, {finding['confidence']} confidence)")
            print(f"  source at {src['file']}:{src['line']}:{src['column']}")
        for diagnostic in result["diagnostics"]:
            print(f"{diagnostic['file']}:{diagnostic.get('line', 1)}: {diagnostic['kind']}: {diagnostic['message']}", file=sys.stderr)
        for error in result["parse_errors"]:
            print(f"{error['file']}:{error.get('line', 1)}: syntax error: {error['message']}", file=sys.stderr)
        if not result["findings"]:
            print("No tainted source-to-sink flows found.")
    return 1 if result["findings"] else 0


if __name__ == "__main__":
    sys.exit(main())
