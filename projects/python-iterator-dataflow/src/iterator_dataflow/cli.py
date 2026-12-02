from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import AnalysisLimits, analyze


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Python generator and iterator dataflow")
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--max-nodes", type=int, default=20_000)
    parser.add_argument("--max-aliases", type=int, default=64)
    args = parser.parse_args()
    if args.max_nodes < 1 or args.max_aliases < 1:
        parser.error("analysis limits must be positive")
    results = []
    for path in args.files:
        try:
            findings = analyze(path.read_text(encoding="utf-8"), str(path),
                               AnalysisLimits(args.max_nodes, args.max_aliases))
        except (OSError, SyntaxError, UnicodeError) as error:
            print(f"{path}: {error}", file=sys.stderr)
            return 2
        results.append({"file": str(path), "diagnostics": findings})
    if args.format == "json":
        print(json.dumps(results, sort_keys=True, indent=2))
    else:
        for result in results:
            for item in result["diagnostics"]:
                print(f"{result['file']}:{item['line']}:{item['column'] + 1}: {item['confidence']} {item['code']}: {item['message']} [{item['dataflow']}]")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
