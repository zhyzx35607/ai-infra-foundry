#!/usr/bin/env python3
"""Enumerate a tiny speculative-decoding state space and check exact parity."""

from __future__ import annotations

import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from _finite_oracle import (  # noqa: E402
    compare_distributions,
    enumerate_speculative_distribution,
    enumerate_target_distribution,
    seeded_distributions,
)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--enumerate-vocab", type=int, default=3)
    parser.add_argument("--draft-length", type=int, default=3)
    parser.add_argument("--seed", type=int, default=132)
    args = parser.parse_args()

    draft_rows, target_rows, eos_token = seeded_distributions(
        args.enumerate_vocab, args.draft_length, args.seed
    )
    exact_target = enumerate_target_distribution(target_rows, eos_token)
    exact_speculative = enumerate_speculative_distribution(
        draft_rows, target_rows, eos_token
    )
    maximum_error = compare_distributions(exact_target, exact_speculative)
    if abs(sum(exact_target.values()) - 1.0) > 1e-12:
        raise AssertionError("target sequence distribution does not sum to one")
    if abs(sum(exact_speculative.values()) - 1.0) > 1e-12:
        raise AssertionError("speculative sequence distribution does not sum to one")

    eos_probability = sum(
        probability for sequence, probability in exact_speculative.items()
        if sequence and sequence[-1] == eos_token
    )
    if eos_probability <= 0.0:
        raise AssertionError("EOS termination was not represented in the state space")

    print(
        "exact oracle passed: "
        f"vocab={args.enumerate_vocab} draft_length={args.draft_length} "
        f"seed={args.seed} sequences={len(exact_target)} "
        f"max_target_parity_error={maximum_error:.3g} "
        f"eos_probability={eos_probability:.6f}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
