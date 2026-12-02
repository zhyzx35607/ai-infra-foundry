"""Command-line interface."""

from __future__ import annotations

import argparse
import sys

from .analyzer import Severity, findings_json, scan_path


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit Python source for structurally risky regexes")
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan")
    parser.add_argument("--format", choices=("json", "text"), default="text")
    parser.add_argument("--min-severity", choices=("low", "medium", "high"), default="low")
    args = parser.parse_args()
    findings = []
    for path in sorted(args.paths):
        findings.extend(scan_path(path, Severity.parse(args.min_severity)))
    findings.sort(key=lambda f: (f.path, f.line, f.column, f.rule, f.pattern))
    if args.format == "json":
        print(findings_json(findings))
    else:
        for finding in findings:
            print(f"{finding.path}:{finding.line}:{finding.column}: {finding.severity} {finding.rule} ({finding.confidence}): {finding.explanation}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
