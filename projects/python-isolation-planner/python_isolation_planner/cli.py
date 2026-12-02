"""JSON-only command line interface for policy planning."""

from __future__ import annotations

import argparse
import json
import sys
from typing import Any

from .planner import PolicyError, plan


def main() -> int:
    parser = argparse.ArgumentParser(description="Plan a constrained Python subprocess launch (never executes it).")
    parser.add_argument("--explain", action="store_true", help="include control classifications and policy gaps")
    args = parser.parse_args()
    try:
        document: Any = json.load(sys.stdin)
        if not isinstance(document, dict) or set(document) - {"task", "platform"} or "task" not in document:
            raise PolicyError("input must be an object with task and optional platform")
        result = plan(document["task"], document.get("platform"))
        if not args.explain:
            result = {key: value for key, value in result.items() if key not in {"controls", "gaps"}}
        json.dump(result, sys.stdout, sort_keys=True, separators=(",", ":"))
        sys.stdout.write("\n")
        return 0
    except (PolicyError, json.JSONDecodeError) as exc:
        json.dump({"error": str(exc)}, sys.stdout, sort_keys=True, separators=(",", ":"))
        sys.stdout.write("\n")
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
