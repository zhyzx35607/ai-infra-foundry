"""Command-line interface."""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import asdict

from .analyzer import Diagnostic, Severity, scan_path


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit Python source for structurally risky regexes")
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan")
    parser.add_argument("--format", choices=("json", "text"), default="text")
    parser.add_argument("--min-severity", choices=("low", "medium", "high"), default="low")
    parser.add_argument("--exclude", action="append", default=[], help="Exclude glob or relative directory, repeatable")
    args = parser.parse_args()
    findings = []
    diagnostics: list[Diagnostic] = []
    for path in sorted(args.paths):
        findings.extend(scan_path(path, Severity.parse(args.min_severity), args.exclude, diagnostics))
    findings.sort(key=lambda f: (f.path, f.line, f.column, f.rule, f.pattern))
    if args.format == "json":
        print(json.dumps({"findings": [asdict(item) for item in findings], "diagnostics": [asdict(item) for item in diagnostics]}, sort_keys=True, indent=2))
    else:
        for finding in findings:
            print(f"{finding.path}:{finding.line}:{finding.column}: {finding.severity} {finding.rule} ({finding.confidence}): {finding.explanation}")
        for diagnostic in diagnostics:
            print(f"{diagnostic.path}:{diagnostic.line}:{diagnostic.column}: unsupported or invalid syntax: {diagnostic.message}", file=sys.stderr)
    return 1 if findings else (2 if diagnostics else 0)


if __name__ == "__main__":
    sys.exit(main())
