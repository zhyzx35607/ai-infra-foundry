"""Command line interface for trace generation, simulation, and policy sweeps."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .model import TraceError, generate_workload, load_trace, write_trace
from .simulator import Policy, policy_sweep, simulate


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="prompt-cache-sim")
    sub = parser.add_subparsers(dest="command", required=True)
    generate = sub.add_parser("generate", help="write a deterministic JSONL workload")
    generate.add_argument("output", type=Path)
    generate.add_argument("--seed", type=int, default=1)
    generate.add_argument("--requests", type=int, default=1000)
    generate.add_argument("--tenants", type=int, default=4)
    generate.add_argument("--prefixes", type=int, default=16)
    generate.add_argument("--repeat-probability", type=float, default=0.7)
    generate.add_argument("--max-tokens", type=int, default=2048)
    for name in ("simulate", "sweep"):
        run = sub.add_parser(name, help=f"run a {name} against a JSONL trace")
        run.add_argument("trace", type=Path)
        run.add_argument("--capacity", type=int, required=True)
        run.add_argument("--ttl", type=float, default=10.0)
        run.add_argument("--min-priority", type=int, default=2)
        run.add_argument(
            "--policy", choices=("lru", "ttl-admission", "ttl-eviction", "priority"), default="lru"
        )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "generate":
            trace = generate_workload(
                args.seed,
                args.requests,
                args.tenants,
                args.prefixes,
                args.repeat_probability,
                args.max_tokens,
            )
            write_trace(trace, args.output)
            print(
                json.dumps(
                    {"seed": args.seed, "requests": len(trace), "output": str(args.output)},
                    sort_keys=True,
                )
            )
            return 0
        trace = load_trace(args.trace)
        if args.command == "sweep":
            results = [
                simulate(trace, args.capacity, p).as_dict()
                for p in policy_sweep(args.ttl, args.min_priority)
            ]
        else:
            policies = {
                "lru": Policy("lru"),
                "ttl-admission": Policy("ttl-admission", admission="ttl", ttl=args.ttl),
                "ttl-eviction": Policy("ttl-eviction", eviction="ttl", ttl=args.ttl),
                "priority": Policy(
                    "priority", admission="priority", ttl=args.ttl, min_priority=args.min_priority
                ),
            }
            results = [simulate(trace, args.capacity, policies[args.policy]).as_dict()]
        print(
            json.dumps(
                results if args.command == "sweep" else results[0],
                sort_keys=True,
                separators=(",", ":"),
            )
        )
        return 0
    except (OSError, TraceError, ValueError) as exc:
        print(f"prompt-cache-sim: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
