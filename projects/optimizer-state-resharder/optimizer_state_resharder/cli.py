"""Command-line interface for the offline optimizer state resharder."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .engine import compare_logical_state, execute_reshard, generate_fixture
from .planner import plan_reshard
from .schema import load_manifest


def _fixture_specs(parameters: int, elements: int, dtype: str) -> list[tuple[str, tuple[int, ...], str, int]]:
    if parameters < 1:
        raise ValueError("--parameters must be at least 1")
    if elements < 1:
        raise ValueError("--elements must be at least 1")
    # Spread the requested count across parameters while keeping stable IDs and
    # non-scalar shapes. The final parameter absorbs the remainder.
    base, extra = divmod(elements, parameters)
    specs = []
    for index in range(parameters):
        size = base + (index < extra)
        if size == 0:
            continue
        specs.append((f"parameter.{index:05d}", (size,), dtype, index + 1))
    return specs


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="optimizer-state-resharder",
        description="Offline, bounded-buffer Adam moment checkpoint resharding.",
    )
    commands = parser.add_subparsers(dest="command", required=True)

    fixture = commands.add_parser("fixture", help="generate a deterministic local checkpoint")
    fixture.add_argument("--output", type=Path, required=True, help="new fixture directory")
    fixture.add_argument("--world-size", type=int, required=True)
    fixture.add_argument("--parameters", type=int, default=8)
    fixture.add_argument("--elements", type=int, default=4096, help="total elements across parameters")
    fixture.add_argument("--dtype", choices=("float32", "float64"), default="float32")
    fixture.add_argument("--seed", type=int, default=1812)

    plan = commands.add_parser("plan", help="show interval transfers for a target world size")
    plan.add_argument("--manifest", type=Path, required=True)
    plan.add_argument("--target-world", type=int, required=True)

    execute = commands.add_parser("execute", help="stream moments into a new checkpoint")
    execute.add_argument("--manifest", type=Path, required=True)
    execute.add_argument("--target-world", type=int, required=True)
    execute.add_argument("--output", type=Path, required=True, help="new destination checkpoint directory")
    execute.add_argument("--buffer-mib", type=float, default=4.0)
    execute.add_argument(
        "--interrupt-after-bytes",
        type=int,
        help=argparse.SUPPRESS,
    )

    compare = commands.add_parser("compare", help="compare two logical optimizer states exactly")
    compare.add_argument("--left-manifest", type=Path, required=True)
    compare.add_argument("--right-manifest", type=Path, required=True)

    return parser


def _run(args: argparse.Namespace) -> int:
    if args.command == "fixture":
        specs = _fixture_specs(args.parameters, args.elements, args.dtype)
        manifest = generate_fixture(args.output, args.world_size, specs, args.seed)
        print(json.dumps({"manifest": str(args.output / "manifest.json"), "parameters": len(manifest.parameters), "world_size": manifest.world_size}, sort_keys=True))
        return 0

    if args.command == "plan":
        manifest = load_manifest(args.manifest)
        plan = plan_reshard(manifest, args.target_world)
        elements_by_rank = [sum(interval.end - interval.start for interval in shard.intervals) for shard in plan.shards]
        print(json.dumps({
            "source_world_size": manifest.world_size,
            "target_world_size": plan.target_world_size,
            "parameters": len(manifest.parameters),
            "transfer_count": len(plan.transfers),
            "elements_by_target_rank": elements_by_rank,
            "zero_length_ranks": [rank for rank, count in enumerate(elements_by_rank) if count == 0],
        }, sort_keys=True))
        return 0

    if args.command == "execute":
        if args.buffer_mib <= 0:
            raise ValueError("--buffer-mib must be positive")
        buffer_bytes = int(args.buffer_mib * 1024 * 1024)
        result = execute_reshard(
            args.manifest,
            args.output,
            args.target_world,
            buffer_bytes,
            interrupt_after_bytes=args.interrupt_after_bytes,
        )
        print(json.dumps({"manifest": str(args.output / "manifest.json"), "world_size": result.world_size}, sort_keys=True))
        return 0

    if args.command == "compare":
        compare_logical_state(args.left_manifest, args.left_manifest.parent, args.right_manifest, args.right_manifest.parent)
        print("logical optimizer states match exactly")
        return 0

    raise AssertionError(f"unhandled command {args.command}")


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return _run(args)
    except (OSError, ValueError, RuntimeError, InterruptedError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
