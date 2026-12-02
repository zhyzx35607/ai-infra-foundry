"""Command-line entry point."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

from .compare import compare
from .extract import extract_package, load_exports


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Compare public Python typing APIs between two source trees")
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--exports", type=Path, help="JSON module-to-exported-names configuration")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    args = parser.parse_args(argv)
    try:
        rules = load_exports(args.exports)
        findings = compare(extract_package(args.before, rules), extract_package(args.after, rules))
    except (OSError, ValueError, json.JSONDecodeError) as error:
        parser.error(str(error))
    if args.format == "json":
        print(json.dumps([finding.to_dict() for finding in findings], indent=2, sort_keys=True))
    elif findings:
        for finding in findings:
            where = f"{finding.file}:{finding.line}: " if finding.file else ""
            print(f"{where}{finding.severity}: {finding.symbol}: {finding.change}: {finding.message}")
    else:
        print("No compatibility findings.")
    return 1 if any(f.severity == "breaking" for f in findings) else 0
