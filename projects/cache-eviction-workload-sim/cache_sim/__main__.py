"""Command line interface for trace generation and policy sweeps."""

import argparse
import json
import sys
from dataclasses import asdict
from pathlib import Path

from .generator import PhaseSpec, generate_trace
from .model import TraceEvent, validate_trace
from .simulator import simulate


def _write_json(path: str, value: object) -> None:
    rendered = json.dumps(value, indent=2, sort_keys=True) + "\n"
    if path == "-":
        sys.stdout.write(rendered)
    else:
        Path(path).write_text(rendered, encoding="utf-8")


def _read_trace(path: str) -> tuple[list[TraceEvent], object | None]:
    raw = json.loads(Path(path).read_text(encoding="utf-8"))
    records = raw.get("events") if isinstance(raw, dict) else raw
    if not isinstance(records, list):
        raise ValueError("trace JSON must be an event array or an object with an events array")
    events = [TraceEvent.from_dict(record) for record in records]
    validate_trace(events)
    return events, raw.get("metadata") if isinstance(raw, dict) else None


def _generate(args: argparse.Namespace) -> None:
    phase_specs = args.phase or [f"{args.phase_label}:{args.distribution}:{args.requests}"]
    phases = []
    for spec in phase_specs:
        parts = spec.split(":")
        if len(parts) != 3:
            raise ValueError("each --phase must use LABEL:DISTRIBUTION:REQUESTS")
        label, distribution, requests = parts
        if distribution not in {"uniform", "zipf", "scan"}:
            raise ValueError(f"invalid distribution in --phase: {distribution}")
        try:
            request_count = int(requests)
        except ValueError as error:
            raise ValueError("--phase request counts must be integers") from error
        phases.append(
            PhaseSpec(
                label=label,
                requests=request_count,
                distribution=distribution,
                key_space=args.key_space,
                hot_keys=args.hot_keys,
                hot_fraction=args.hot_fraction,
                zipf_exponent=args.zipf_exponent,
            )
        )
    events = generate_trace(
        args.seed,
        phases,
        size_range=(args.min_size, args.max_size),
        ttl_range=None if args.no_expiry else (args.min_ttl, args.max_ttl),
        expiry_rate=args.expiry_rate,
    )
    _write_json(
        args.output,
        {
            "metadata": {
                "seed": args.seed,
                "key_space": args.key_space,
                "phases": [
                    {
                        "label": phase.label,
                        "requests": phase.requests,
                        "distribution": phase.distribution,
                    }
                    for phase in phases
                ],
            },
            "events": [asdict(event) for event in events],
        },
    )


def _sweep(args: argparse.Namespace) -> None:
    events, metadata = _read_trace(args.trace)
    policies = [name.strip() for name in args.policies.split(",") if name.strip()]
    if not policies or len(set(policies)) != len(policies):
        raise ValueError("policies must be a non-empty comma-separated list without duplicates")
    _write_json(
        args.output,
        {
            "trace": args.trace,
            "trace_metadata": metadata,
            "requests": len(events),
            "capacity_bytes": args.capacity,
            "results": [
                simulate(
                    events,
                    capacity_bytes=args.capacity,
                    policy_name=policy,
                    protected_ratio=args.protected_ratio,
                )
                for policy in policies
            ],
        },
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    generate = commands.add_parser("generate", help="generate a seeded JSON trace")
    generate.add_argument("--seed", type=int, required=True)
    generate.add_argument("--requests", type=int, default=10_000)
    generate.add_argument("--distribution", choices=("uniform", "zipf", "scan"), default="zipf")
    generate.add_argument("--key-space", type=int, default=100)
    generate.add_argument("--hot-keys", type=int, default=10)
    generate.add_argument("--hot-fraction", type=float, default=0.8)
    generate.add_argument("--zipf-exponent", type=float, default=1.1)
    generate.add_argument(
        "--phase",
        action="append",
        help="phase as LABEL:DISTRIBUTION:REQUESTS, repeatable",
    )
    generate.add_argument("--phase-label", default="default")
    generate.add_argument("--min-size", type=int, default=1)
    generate.add_argument("--max-size", type=int, default=4096)
    generate.add_argument("--min-ttl", type=int, default=10)
    generate.add_argument("--max-ttl", type=int, default=100)
    generate.add_argument("--expiry-rate", type=float, default=0.25)
    generate.add_argument("--no-expiry", action="store_true")
    generate.add_argument("--output", default="-")
    generate.set_defaults(handler=_generate)

    sweep = commands.add_parser("sweep", help="replay a trace against eviction policies")
    sweep.add_argument("--trace", required=True)
    sweep.add_argument("--capacity", type=int, required=True)
    sweep.add_argument("--policies", default="lru,lfu,slru")
    sweep.add_argument("--protected-ratio", type=float, default=0.8)
    sweep.add_argument("--output", default="-")
    sweep.set_defaults(handler=_sweep)
    return parser


def main() -> None:
    args = build_parser().parse_args()
    try:
        args.handler(args)
    except (OSError, ValueError, json.JSONDecodeError) as error:
        raise SystemExit(f"error: {error}") from error


if __name__ == "__main__":
    main()
