"""Command line interface."""
import argparse
import json
from pathlib import Path
from .analyzer import analyze_source


def main(argv=None):
    parser = argparse.ArgumentParser(description="Analyze Python regex call sites and input flow")
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--format", choices=("json", "text"), default="json")
    parser.add_argument("--max-nodes", type=int, default=20_000)
    args = parser.parse_args(argv)
    reports = [analyze_source(p.read_text(encoding="utf-8"), str(p), args.max_nodes) for p in sorted(args.files)]
    if args.format == "json":
        print(json.dumps(reports, sort_keys=True, separators=(",", ":")))
    else:
        for report in reports:
            for f in report["findings"]:
                print(f"{f['file']}:{f['line']}:{f['column']}: input={f['input_flow']} regex_risk={f['risk']['level']} ({f['assessment']})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
