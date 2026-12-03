"""Command-line benchmark for CPU tiled attention with online softmax.

This is an algorithmic CPU reference benchmark, not a GPU FlashAttention
performance comparison.  Run it from this project directory with
``python -m online_attention.benchmark``.
"""

from __future__ import annotations

import argparse
import json
import statistics
import time
from typing import Callable

import numpy as np

from . import dense_attention, tiled_attention
from .workloads import make_adversarial_workload


def _timed_runs(
    function: Callable[[], tuple[np.ndarray, object]], repeats: int
) -> tuple[list[float], np.ndarray, object]:
    """Warm up once, then return elapsed samples, output, and allocation stats."""

    function()
    elapsed: list[float] = []
    output: np.ndarray | None = None
    stats: object | None = None
    for _ in range(repeats):
        start = time.perf_counter()
        output, stats = function()
        elapsed.append(time.perf_counter() - start)
    assert output is not None and stats is not None
    return elapsed, output, stats


def _stats_json(stats: object) -> dict[str, object]:
    shape = getattr(stats, "peak_score_workspace_shape")
    return {
        "input_bytes": int(getattr(stats, "input_bytes")),
        "output_bytes": int(getattr(stats, "output_bytes")),
        "peak_temporary_score_shape": [int(size) for size in shape],
        "peak_temporary_score_elements": int(
            getattr(stats, "peak_score_workspace_elements")
        ),
        "peak_temporary_score_bytes": int(
            getattr(stats, "peak_score_workspace_bytes")
        ),
        "score_workspace_allocations": int(
            getattr(stats, "score_workspace_allocations")
        ),
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Benchmark the CPU tiled online-softmax attention reference kernel; "
            "this does not claim GPU FlashAttention parity."
        )
    )
    parser.add_argument("--query-length", type=int, default=513)
    parser.add_argument("--key-length", type=int, default=509)
    parser.add_argument("--head-dim", type=int, default=64)
    parser.add_argument("--value-dim", type=int, default=64)
    parser.add_argument("--batch-size", type=int, default=1)
    parser.add_argument("--query-tile-size", type=int, default=64)
    parser.add_argument("--key-tile-size", type=int, default=64)
    parser.add_argument("--dtype", choices=("float32", "float64"), default="float64")
    parser.add_argument("--seed", type=int, default=731)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--causal", action="store_true")
    parser.add_argument("--padding-rate", type=float, default=0.1)
    parser.add_argument(
        "--compare-dense",
        action="store_true",
        help="also time the O(query_length * key_length) dense reference",
    )
    parser.add_argument("--rtol", type=float, default=2e-5)
    parser.add_argument("--atol", type=float, default=2e-6)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if min(
        args.query_length,
        args.key_length,
        args.head_dim,
        args.value_dim,
        args.batch_size,
        args.query_tile_size,
        args.key_tile_size,
        args.repeats,
    ) <= 0:
        parser.error("lengths, dimensions, tile sizes, and repeats must be positive")
    if not 0.0 <= args.padding_rate <= 1.0:
        parser.error("--padding-rate must be between 0 and 1")

    workload = make_adversarial_workload(
        seed=args.seed,
        dtype=np.dtype(args.dtype),
        query_length=args.query_length,
        key_length=args.key_length,
        head_dim=args.head_dim,
        value_dim=args.value_dim,
        batch_size=args.batch_size,
        causal=args.causal,
        padding_rate=args.padding_rate,
        extreme_logits=True,
        name="benchmark-adversarial",
    )
    common = {
        "causal": workload.causal,
        "key_padding_mask": workload.key_padding_mask,
        "scale": workload.scale,
        "return_stats": True,
    }
    tiled_times, tiled_output, tiled_stats = _timed_runs(
        lambda: tiled_attention(
            workload.query,
            workload.key,
            workload.value,
            query_tile_size=args.query_tile_size,
            key_tile_size=args.key_tile_size,
            **common,
        ),
        args.repeats,
    )
    pair_count = args.batch_size * args.query_length * args.key_length
    report: dict[str, object] = {
        "kernel": "cpu_tiled_online_softmax",
        "scope": "algorithmic CPU reference; not a GPU FlashAttention claim",
        "workload": {
            "query_shape": list(workload.query.shape),
            "key_shape": list(workload.key.shape),
            "value_shape": list(workload.value.shape),
            "dtype": args.dtype,
            "causal": workload.causal,
            "padding_rate": args.padding_rate,
            "seed": args.seed,
            "query_tile_size": args.query_tile_size,
            "key_tile_size": args.key_tile_size,
        },
        "tiled": {
            "mean_seconds": statistics.mean(tiled_times),
            "min_seconds": min(tiled_times),
            "query_key_pairs_per_second": pair_count / statistics.mean(tiled_times),
            "allocations": _stats_json(tiled_stats),
        },
    }

    if args.compare_dense:
        dense_times, dense_output, dense_stats = _timed_runs(
            lambda: dense_attention(
                workload.query,
                workload.key,
                workload.value,
                **common,
            ),
            args.repeats,
        )
        try:
            np.testing.assert_allclose(
                tiled_output,
                dense_output,
                rtol=args.rtol,
                atol=args.atol,
            )
        except AssertionError as exc:
            raise SystemExit(f"tiled output disagrees with dense reference: {exc}") from exc
        report["dense"] = {
            "mean_seconds": statistics.mean(dense_times),
            "min_seconds": min(dense_times),
            "allocations": _stats_json(dense_stats),
        }
        report["comparison"] = {
            "allclose": True,
            "rtol": args.rtol,
            "atol": args.atol,
            "dense_to_tiled_score_workspace_ratio": (
                int(getattr(dense_stats, "peak_score_workspace_elements"))
                / max(1, int(getattr(tiled_stats, "peak_score_workspace_elements")))
            ),
        }

    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
