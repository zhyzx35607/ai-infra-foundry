"""Command-line parameter sweeps."""

from __future__ import annotations

import argparse
import csv
import sys

from .core import Distribution, SimulationConfig, simulate


def parser() -> argparse.ArgumentParser:
    result = argparse.ArgumentParser(
        description="Sweep draft lengths for synthetic speculative decoding"
    )
    result.add_argument("--vocab-size", type=int, default=16)
    result.add_argument("--target-peak", type=float, default=0.5)
    result.add_argument("--draft-peak", type=float, default=0.5)
    result.add_argument("--draft-lengths", type=int, nargs="+", default=[1, 2, 4, 8])
    result.add_argument("--rounds", type=int, default=10000)
    result.add_argument("--seed", type=int, default=1)
    result.add_argument("--draft-cost", type=float, default=0.2)
    result.add_argument("--verify-cost", type=float, default=1.0)
    result.add_argument("--fallback-cost", type=float, default=1.0)
    return result


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    try:
        target = Distribution.peaked(args.vocab_size, args.target_peak)
        draft = Distribution.peaked(args.vocab_size, args.draft_peak)
        writer = csv.writer(sys.stdout)
        writer.writerow((
            "draft_length", "acceptance_rate", "tokens_per_round",
            "throughput", "baseline_throughput", "speedup"
        ))
        for length in args.draft_lengths:
            config = SimulationConfig(
                length, args.rounds, args.seed, args.draft_cost,
                args.verify_cost, args.fallback_cost
            )
            result = simulate(target, draft, config)
            writer.writerow((
                length, f"{result.acceptance_rate:.6f}",
                f"{result.output_tokens / config.rounds:.6f}",
                f"{result.throughput:.6f}",
                f"{result.baseline_throughput:.6f}",
                f"{result.speedup:.6f}"
            ))
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
