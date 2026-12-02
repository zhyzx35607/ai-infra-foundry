"""Command line entry point."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .planner import PlannerError, plan


def main() -> int:
    parser = argparse.ArgumentParser(description="Plan dependency marker activation across a local matrix")
    parser.add_argument("metadata", type=Path, help="local JSON metadata file")
    args = parser.parse_args()
    try:
        data = json.loads(args.metadata.read_text(encoding="utf-8"))
        output = plan(data)
    except (OSError, json.JSONDecodeError, PlannerError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(output, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
