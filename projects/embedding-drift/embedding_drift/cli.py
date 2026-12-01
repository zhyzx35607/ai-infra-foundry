"""Command line interface for references, comparisons, generation, and benchmarks."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .ingest import load_summary
from .report import compare
from .summary import Summary
from .synthetic import benchmark, generate


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="embedding-drift")
    sub = parser.add_subparsers(dest="command", required=True)
    reference = sub.add_parser("reference", help="summarize a reference JSONL batch")
    reference.add_argument("input")
    reference.add_argument("output")
    reference.add_argument("--dimension", type=int, required=True)
    reference.add_argument("--seed", type=int, default=17)
    reference.add_argument("--projections", type=int, default=16)
    reference.add_argument("--max-rows", type=int, default=10_000_000)
    reference.add_argument("--max-line-bytes", type=int, default=1_000_000)
    reference.add_argument("--window-id")
    check = sub.add_parser("compare", help="compare a JSONL batch to a reference")
    check.add_argument("reference")
    check.add_argument("input")
    check.add_argument("--output", default="-")
    check.add_argument("--mean-threshold", type=float, default=0.25)
    check.add_argument("--variance-ratio-threshold", type=float, default=2.0)
    check.add_argument("--norm-cdf-threshold", type=float, default=0.2)
    check.add_argument("--projection-cdf-threshold", type=float, default=0.2)
    check.add_argument("--max-rows", type=int, default=10_000_000)
    check.add_argument("--max-line-bytes", type=int, default=1_000_000)
    check.add_argument("--window-id")
    synth = sub.add_parser("generate", help="write seeded synthetic JSONL embeddings")
    synth.add_argument("output")
    synth.add_argument("--rows", type=int, default=1000)
    synth.add_argument("--dimension", type=int, default=8)
    synth.add_argument("--seed", type=int, default=17)
    synth.add_argument("--shift", type=float, default=0.0)
    bench = sub.add_parser("benchmark", help="measure summary throughput and traced memory")
    bench.add_argument("--sizes", default="1000,10000,100000")
    bench.add_argument("--dimension", type=int, default=32)
    bench.add_argument("--seed", type=int, default=17)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "generate":
            generate(args.output, rows=args.rows, dimension=args.dimension, seed=args.seed, shift=args.shift)
            return 0
        if args.command == "benchmark":
            sizes = [int(value) for value in args.sizes.split(",")]
            if any(value < 1 for value in sizes):
                raise ValueError("benchmark sizes must be positive")
            print(json.dumps(benchmark(sizes=sizes, dimension=args.dimension, seed=args.seed), indent=2,
                             sort_keys=True))
            return 0
        if args.command == "reference":
            summary = load_summary(args.input, args.dimension, seed=args.seed,
                                   projection_count=args.projections, max_rows=args.max_rows,
                                   max_line_bytes=args.max_line_bytes)
            summary.window_id = args.window_id
            Path(args.output).write_text(json.dumps(summary.to_dict(), sort_keys=True, indent=2) + "\n",
                                         encoding="utf-8")
            return 0
        raw = json.loads(Path(args.reference).read_text(encoding="utf-8"))
        reference = Summary(raw["dimension"], seed=raw["seed"],
                            projection_count=len(raw["projections"]),
                            histogram_bins=int(raw["norm_histogram"]["bins"]))
        reference.window_id = raw.get("window_id")
        if not isinstance(raw["count"], int) or raw["count"] < 1:
            raise ValueError("reference count must be a positive integer")
        reference.count = raw["count"]
        from .summary import Histogram, Moments
        reference.dimensions = [Moments(int(item["count"]), float(item["mean"]),
                                        float(item["variance"]) * int(item["count"]))
                               for item in raw["dimensions"]]
        reference.norms = Moments(int(raw["norm"]["count"]), float(raw["norm"]["mean"]),
                                  float(raw["norm"]["variance"]) * int(raw["norm"]["count"]))
        def restore(histogram: Histogram, data: dict[str, object]) -> None:
            histogram.counts = [int(value) for value in data["counts"]]
            histogram.underflow = int(data["underflow"])
            histogram.overflow = int(data["overflow"])
        restore(reference.norm_histogram, raw["norm_histogram"])
        reference.projections = [Moments(int(item["count"]), float(item["mean"]),
                                         float(item["variance"]) * int(item["count"]))
                                 for item in raw["projections"]]
        for hist, data in zip(reference.projection_histograms, raw["projection_histograms"]):
            restore(hist, data)
        if len(raw["dimensions"]) != reference.dimension or len(raw["projection_histograms"]) != reference.projection_count:
            raise ValueError("reference summary dimensions or projections are inconsistent")
        if any(moment.count != reference.count for moment in reference.dimensions +
               reference.projections) or reference.norms.count != reference.count:
            raise ValueError("reference summary moment counts are inconsistent")
        batch = load_summary(args.input, reference.dimension, seed=reference.seed,
                             projection_count=reference.projection_count,
                             histogram_bins=reference.norm_histogram.bins,
                             max_rows=args.max_rows, max_line_bytes=args.max_line_bytes)
        batch.window_id = args.window_id
        report = compare(reference, batch, mean_threshold=args.mean_threshold,
                         variance_ratio_threshold=args.variance_ratio_threshold,
                         norm_cdf_threshold=args.norm_cdf_threshold,
                         projection_cdf_threshold=args.projection_cdf_threshold)
        rendered = json.dumps(report, sort_keys=True, indent=2) + "\n"
        if args.output == "-":
            sys.stdout.write(rendered)
        else:
            Path(args.output).write_text(rendered, encoding="utf-8")
        return 1 if report["status"] == "alert" else 0
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as exc:
        print(f"embedding-drift: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
