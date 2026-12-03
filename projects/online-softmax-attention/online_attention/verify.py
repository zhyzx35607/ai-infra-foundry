"""Adversarial randomized checks for the tiled attention implementation."""

from __future__ import annotations

import argparse
import sys

import numpy as np

from . import dense_attention, tiled_attention


def run_verification(
    *,
    seed: int = 731,
    cases: int = 80,
    dtype: str | np.dtype = "float64",
    rtol: float = 1e-9,
    atol: float = 1e-10,
) -> None:
    """Compare tiled attention with dense attention across awkward inputs."""
    if cases < 1:
        raise ValueError("cases must be positive")
    if rtol < 0 or atol < 0:
        raise ValueError("rtol and atol must be non-negative")

    np_dtype = np.dtype(dtype)
    if np_dtype not in (np.dtype("float32"), np.dtype("float64")):
        raise ValueError("dtype must be float32 or float64")

    rng = np.random.default_rng(seed)
    for case in range(cases):
        # Deliberately avoid tile-aligned dimensions and vary batches, feature
        # widths, and value widths independently.
        batch = 1 if case % 3 == 0 else int(rng.integers(2, 5))
        query_length = int(rng.integers(1, 38))
        key_length = int(rng.integers(1, 42))
        key_dim = int(rng.integers(1, 14))
        value_dim = int(rng.integers(1, 12))
        query_tile = int(rng.integers(1, min(query_length, 13) + 1))
        key_tile = int(rng.integers(1, min(key_length, 15) + 1))

        # Large-but-finite components produce logits with a wide dynamic range
        # while keeping the matrix products representable in either dtype.
        magnitude = (0.3, 1.0, 4.0, 12.0)[case % 4]
        query = (rng.standard_normal((batch, query_length, key_dim)) * magnitude).astype(np_dtype)
        key = (rng.standard_normal((batch, key_length, key_dim)) * magnitude).astype(np_dtype)
        value = rng.standard_normal((batch, key_length, value_dim)).astype(np_dtype)

        causal = bool(case % 2)
        padding = rng.random((batch, key_length)) < 0.18
        # Ensure every run exercises the defined all-masked-row behavior.
        # A fully padded batch has every query row masked regardless of causal mode.
        if case % 4 == 0:
            padding[0, :] = True
        elif case % 4 == 1 and key_length > 1:
            # Combined causal and padding masks can mask early query rows.
            padding[0, 0] = True

        dense = dense_attention(
            query,
            key,
            value,
            causal=causal,
            key_padding_mask=padding,
        )
        tiled, stats = tiled_attention(
            query,
            key,
            value,
            query_tile_size=query_tile,
            key_tile_size=key_tile,
            causal=causal,
            key_padding_mask=padding,
            return_stats=True,
        )
        try:
            np.testing.assert_allclose(tiled, dense, rtol=rtol, atol=atol)
        except AssertionError as exc:
            raise AssertionError(
                f"case {case}: tiled/dense mismatch for Q={query.shape}, K={key.shape}, "
                f"tiles=({query_tile}, {key_tile}), causal={causal}"
            ) from exc

        expected_bound = (min(query_tile, query_length), min(key_tile, key_length))
        actual_shape = tuple(stats.peak_score_workspace_shape)
        if len(actual_shape) != 2 or any(a > b for a, b in zip(actual_shape, expected_bound)):
            raise AssertionError(
                f"case {case}: score workspace {actual_shape} exceeds tile bound {expected_bound}"
            )
        if stats.peak_score_workspace_elements > expected_bound[0] * expected_bound[1]:
            raise AssertionError(f"case {case}: score workspace element count exceeds tile bound")
        if stats.peak_score_workspace_bytes != (
            stats.peak_score_workspace_elements * np_dtype.itemsize
        ):
            raise AssertionError(f"case {case}: score workspace byte instrumentation is inconsistent")
        if stats.output_bytes != tiled.nbytes:
            raise AssertionError(f"case {case}: output storage instrumentation is inconsistent")

        # Dense reference defines all-masked rows as zero as well. Here these
        # rows are predictable because the whole first batch is padded.
        if case % 4 == 0 and np.any(tiled[0] != 0):
            raise AssertionError(f"case {case}: fully masked rows must produce exact zeros")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=731)
    parser.add_argument("--cases", type=int, default=80)
    parser.add_argument("--dtype", choices=("float32", "float64"), default="float64")
    parser.add_argument("--rtol", type=float, default=1e-9)
    parser.add_argument("--atol", type=float, default=1e-10)
    args = parser.parse_args(argv)
    try:
        run_verification(
            seed=args.seed,
            cases=args.cases,
            dtype=args.dtype,
            rtol=args.rtol,
            atol=args.atol,
        )
    except (AssertionError, ValueError) as exc:
        print(f"verification failed: {exc}", file=sys.stderr)
        return 1
    print(
        f"verified {args.cases} cases (dtype={args.dtype}, seed={args.seed}, "
        f"rtol={args.rtol:g}, atol={args.atol:g})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
