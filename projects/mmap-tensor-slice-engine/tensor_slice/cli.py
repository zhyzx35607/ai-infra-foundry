"""Command-line inspection, extraction, reduction, and fixture generation."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Sequence

from .plan import iter_slice_chunks, plan_slice
from .reader import MappedSafetensors
from .synthetic import generate_checkpoint
from .ops import reduce_slice
from .writer import write_safetensors_stream_atomic


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="tensor-slice")
    subparsers = parser.add_subparsers(dest="command", required=True)

    inspect_parser = subparsers.add_parser("inspect", help="list checkpoint tensors")
    inspect_parser.add_argument("checkpoint", type=Path)

    extract_parser = subparsers.add_parser("extract", help="stream a rectangular tensor slice")
    extract_parser.add_argument("checkpoint", type=Path)
    extract_parser.add_argument("tensor")
    extract_parser.add_argument("output", type=Path)
    extract_parser.add_argument("--slice", dest="selection")
    extract_parser.add_argument("--working-set-bytes", type=int, default=65536)

    reduce_parser = subparsers.add_parser("reduce", help="reduce a rectangular tensor slice")
    reduce_parser.add_argument("checkpoint", type=Path)
    reduce_parser.add_argument("tensor")
    reduce_parser.add_argument("--slice", dest="selection")
    reduce_parser.add_argument("--operation", choices=("sum", "mean", "min", "max"), required=True)
    reduce_parser.add_argument("--working-set-bytes", type=int, default=65536)

    generate_parser = subparsers.add_parser("generate", help="write a seeded sample checkpoint")
    generate_parser.add_argument("output", type=Path)
    generate_parser.add_argument("--seed", type=int, default=731)

    return parser


def _bounds(selection: str | None, shape: tuple[int, ...]) -> tuple[tuple[int, int], ...]:
    if selection is None:
        return tuple((0, dimension) for dimension in shape)
    parts = selection.split(",") if selection else []
    if len(parts) != len(shape):
        raise ValueError(f"expected {len(shape)} slice bounds, received {len(parts)}")
    bounds: list[tuple[int, int]] = []
    for axis, part in enumerate(parts):
        match = re.fullmatch(r"\s*(\d+)\s*:\s*(\d+)\s*", part)
        if match is None:
            raise ValueError(f"axis {axis} bound must use START:STOP syntax")
        bounds.append((int(match.group(1)), int(match.group(2))))
    return tuple(bounds)


def _emit(value: object) -> None:
    print(json.dumps(value, sort_keys=True, allow_nan=True))


def _inspect(checkpoint_path: Path) -> None:
    with MappedSafetensors(checkpoint_path) as checkpoint:
        tensors = [
            {
                "name": info.name,
                "dtype": info.dtype,
                "shape": list(info.shape),
                "selected_bytes": info.nbytes,
            }
            for info in checkpoint.tensors.values()
        ]
    _emit({"checkpoint": str(checkpoint_path), "tensors": tensors})


def _extract(args: argparse.Namespace) -> None:
    if args.working_set_bytes <= 0:
        raise ValueError("working_set_bytes must be a positive integer")
    with MappedSafetensors(args.checkpoint) as checkpoint:
        try:
            info = checkpoint.tensors[args.tensor]
        except KeyError as error:
            raise ValueError(f"tensor {args.tensor!r} was not found") from error
        plan = plan_slice(info, _bounds(args.selection, info.shape))
        output_shape = tuple(stop - start for start, stop in plan.bounds)
        chunks = iter_slice_chunks(checkpoint, plan, args.working_set_bytes)
        write_safetensors_stream_atomic(
            args.output,
            {info.name: (info.dtype, output_shape, chunks)},
        )
        stats = chunks.stats
    _emit(
        {
            "checkpoint": str(args.checkpoint),
            "output": str(args.output),
            "tensor": info.name,
            "dtype": info.dtype,
            "shape": list(output_shape),
            "selected_bytes": stats.selected_bytes,
            "bytes_visited": stats.bytes_visited,
            "chunks": stats.chunks,
            "max_chunk_bytes": stats.max_chunk_bytes,
        }
    )


def _reduce(args: argparse.Namespace) -> None:
    if args.working_set_bytes <= 0:
        raise ValueError("working_set_bytes must be a positive integer")
    with MappedSafetensors(args.checkpoint) as checkpoint:
        try:
            info = checkpoint.tensors[args.tensor]
        except KeyError as error:
            raise ValueError(f"tensor {args.tensor!r} was not found") from error
        plan = plan_slice(info, _bounds(args.selection, info.shape))
        result = reduce_slice(
            checkpoint,
            plan,
            args.operation,
            working_set_bytes=args.working_set_bytes,
        )
    stats = result.stats
    _emit(
        {
            "tensor": info.name,
            "operation": args.operation,
            "result": result.value,
            "selected_bytes": stats.selected_bytes,
            "bytes_visited": stats.bytes_visited,
            "chunks": stats.chunks,
            "max_chunk_bytes": stats.max_chunk_bytes,
        }
    )


def _generate(output_path: Path, seed: int) -> None:
    tensors = generate_checkpoint(output_path, seed=seed)
    _emit(
        {
            "output": str(output_path),
            "seed": seed,
            "tensors": [
                {
                    "name": name,
                    "dtype": dtype,
                    "shape": list(shape),
                    "elements": len(values),
                }
                for name, (dtype, shape, values) in tensors.items()
            ],
        }
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = _parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "inspect":
            _inspect(args.checkpoint)
        elif args.command == "extract":
            _extract(args)
        elif args.command == "reduce":
            _reduce(args)
        else:
            _generate(args.output, args.seed)
    except (OSError, ValueError, OverflowError) as error:
        print(f"tensor-slice: {error}", file=sys.stderr)
        return 2
    return 0
