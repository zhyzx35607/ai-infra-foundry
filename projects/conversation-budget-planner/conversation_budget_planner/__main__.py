"""JSON conversation planner command line."""

from __future__ import annotations

import argparse
import json
import sys

from .planner import PlanningError, plan_conversation, segments_from_json


def main() -> int:
    parser = argparse.ArgumentParser(description="Plan a conversation within a token context budget")
    parser.add_argument("input", nargs="?", help="JSON input file; stdin when omitted")
    parser.add_argument("--max-bytes", type=int, default=4_000_000, help="maximum input size (default: 4 MiB)")
    args = parser.parse_args()
    try:
        if args.max_bytes <= 0:
            raise PlanningError("max-bytes must be positive")
        if args.input:
            with open(args.input, "rb") as source:
                raw = source.read(args.max_bytes + 1)
        else:
            raw = sys.stdin.buffer.read(args.max_bytes + 1)
        if len(raw) > args.max_bytes:
            raise PlanningError(f"input exceeds {args.max_bytes} bytes")
        data = json.loads(raw)
        segments, policy, table = segments_from_json(data)
        plan = plan_conversation(segments, policy, table)
        print(json.dumps(plan.to_dict(), sort_keys=True, separators=(",", ":")))
        return 0
    except (
        OSError,
        ValueError,
        TypeError,
        AttributeError,
        RecursionError,
        OverflowError,
    ) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
