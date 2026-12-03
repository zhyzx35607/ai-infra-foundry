"""Numerical verification and bounded-memory benchmark helpers.

The verifier deliberately computes its reference with a dense matrix product.
That path is only used for small randomized cases, and is independent of the
tile implementation under test.
"""

from __future__ import annotations

import math
import resource
import sys
import time
from typing import Callable, Iterable, Sequence

import numpy as np

from .core import merge_tiles


Adapter = tuple[np.ndarray, np.ndarray, float]


def dense_reference(base: np.ndarray, adapters: Iterable[Adapter]) -> np.ndarray:
    """Return ``base + sum(scale * (B @ A))`` with FP32 accumulation.

    This intentionally creates full updates, so callers should use it only on
    small verification matrices.
    """
    base_array = np.asarray(base)
    if base_array.ndim != 2:
        raise ValueError("base weight must be two-dimensional")
    out = np.array(base_array, dtype=np.float32, copy=True)
    rows, cols = out.shape
    for index, adapter in enumerate(adapters):
        if len(adapter) != 3:
            raise ValueError(f"adapter {index} must be an (A, B, scale) tuple")
        a, b, scale = adapter
        a32 = np.asarray(a, dtype=np.float32)
        b32 = np.asarray(b, dtype=np.float32)
        if a32.ndim != 2 or b32.ndim != 2:
            raise ValueError(f"adapter {index} factors must be two-dimensional")
        rank, in_features = a32.shape
        out_features, b_rank = b32.shape
        if rank <= 0 or in_features != cols or out_features != rows or b_rank != rank:
            raise ValueError(f"adapter {index} factor shapes do not match base weight")
        if not math.isfinite(float(scale)):
            raise ValueError(f"adapter {index} scale must be finite")
        out += (b32 @ a32) * np.float32(scale)
    return out


def _materialize_tiles(
    base: np.ndarray, adapters: Sequence[Adapter], tile_rows: int
) -> np.ndarray:
    """Collect streaming output for a small numerical verification case."""
    rows, cols = base.shape
    chunks: list[np.ndarray] = []
    cursor = 0
    for start, tile in merge_tiles(
        (rows, cols), lambda lo, hi: base[lo:hi], adapters, tile_rows
    ):
        tile = np.asarray(tile)
        expected_rows = min(tile_rows, rows - cursor)
        if start != cursor:
            raise AssertionError(f"merge emitted row {start}; expected {cursor}")
        if tile.shape != (expected_rows, cols):
            raise AssertionError(
                f"merge emitted tile shape {tile.shape}; expected {(expected_rows, cols)}"
            )
        if tile.dtype != np.float32:
            raise AssertionError(f"merge emitted {tile.dtype}; expected float32")
        chunks.append(tile)
        cursor += tile.shape[0]
    if cursor != rows:
        raise AssertionError(f"merge emitted {cursor} of {rows} rows")
    return np.concatenate(chunks, axis=0)


def _expect_value_error(operation: Callable[[], object], label: str) -> None:
    try:
        operation()
    except ValueError:
        return
    raise AssertionError(f"invalid input was accepted: {label}")


def run_verify(seed: int = 1705, cases: int = 100) -> dict[str, object]:
    """Compare the tiled merger to an independent dense reference."""
    if cases <= 0:
        raise ValueError("cases must be positive")
    rng = np.random.default_rng(seed)
    max_abs_error = 0.0

    for case in range(cases):
        rows = int(rng.integers(1, 49))
        cols = int(rng.integers(1, 49))
        adapter_count = int(rng.integers(1, 4))
        base_dtype = np.float16 if case % 3 == 0 else np.float32
        base = rng.normal(0.0, 0.5, size=(rows, cols)).astype(base_dtype)
        adapters: list[Adapter] = []
        for _ in range(adapter_count):
            rank = int(rng.integers(1, min(9, cols) + 1))
            factor_dtype = np.float16 if case % 4 == 0 else np.float32
            a = rng.normal(0.0, 0.2, size=(rank, cols)).astype(factor_dtype)
            b = rng.normal(0.0, 0.2, size=(rows, rank)).astype(factor_dtype)
            scale = float(rng.uniform(-1.25, 1.25))
            adapters.append((a, b, scale))

        # Include one-row tiles and tiles larger than the matrix in the random
        # schedule so edge and full-height handling are exercised regularly.
        tile_rows = (1, rows, rows + 3)[case % 3] if case < 9 else int(rng.integers(1, rows + 4))
        expected = dense_reference(base, adapters)
        actual = _materialize_tiles(base, adapters, tile_rows)
        error = float(np.max(np.abs(actual - expected)))
        max_abs_error = max(max_abs_error, error)
        np.testing.assert_allclose(actual, expected, rtol=2e-5, atol=2e-5)

    # Check both factor validation and tile-size validation independently of
    # the randomized arithmetic cases.
    valid_reader = lambda lo, hi: np.zeros((hi - lo, 4), dtype=np.float32)
    _expect_value_error(
        lambda: list(
            merge_tiles(
                (3, 4),
                valid_reader,
                [(np.zeros((2, 5)), np.zeros((3, 2)), 1.0)],
                2,
            )
        ),
        "adapter input dimension mismatch",
    )
    _expect_value_error(
        lambda: list(merge_tiles((3, 4), valid_reader, [], 0)),
        "zero tile size",
    )

    # The no-adapter path still returns an FP32 copy and covers the final
    # partial tile.
    no_adapter_base = np.arange(15, dtype=np.float16).reshape(5, 3)
    no_adapter = _materialize_tiles(no_adapter_base, [], 2)
    np.testing.assert_array_equal(no_adapter, no_adapter_base.astype(np.float32))

    return {
        "cases": cases,
        "seed": seed,
        "max_abs_error": max_abs_error,
        "status": "ok",
    }


def _peak_rss_mib() -> float:
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # Linux and the BSDs report KiB; macOS reports bytes.
    if sys.platform == "darwin":
        return float(peak) / (1024.0 * 1024.0)
    return float(peak) / 1024.0


def run_benchmark(
    rows: int = 8192,
    cols: int = 4096,
    rank: int = 16,
    tile_rows: int = 128,
    assert_no_full_update_allocation: bool = False,
) -> dict[str, object]:
    """Benchmark tile streaming without retaining a dense base or output.

    The row reader synthesizes zero-valued base tiles on demand. This keeps
    benchmark memory attributable to the merger and its low-rank factors,
    rather than to an in-memory model checkpoint.
    """
    if min(rows, cols, rank, tile_rows) <= 0:
        raise ValueError("rows, cols, rank, and tile_rows must be positive")

    peak_before = _peak_rss_mib()
    rng = np.random.default_rng(1705)
    a = rng.normal(0.0, 0.02, size=(rank, cols)).astype(np.float32)
    b = rng.normal(0.0, 0.02, size=(rows, rank)).astype(np.float32)
    adapters: list[Adapter] = [(a, b, 1.0)]

    def read_rows(start: int, stop: int) -> np.ndarray:
        return np.zeros((stop - start, cols), dtype=np.float32)

    cursor = 0
    tile_count = 0
    max_tile_rows_seen = 0
    checksum = 0.0
    started = time.perf_counter()
    for start, tile in merge_tiles((rows, cols), read_rows, adapters, tile_rows):
        tile_array = np.asarray(tile)
        expected_rows = min(tile_rows, rows - cursor)
        if start != cursor or tile_array.shape != (expected_rows, cols):
            raise AssertionError(
                f"unexpected benchmark tile at row {start}: {tile_array.shape}"
            )
        if tile_array.dtype != np.float32:
            raise AssertionError(f"benchmark output is {tile_array.dtype}, expected float32")
        max_tile_rows_seen = max(max_tile_rows_seen, tile_array.shape[0])
        if assert_no_full_update_allocation and tile_array.shape[0] > tile_rows:
            raise AssertionError("merger emitted a tile larger than the configured bound")
        if (
            assert_no_full_update_allocation
            and rows > tile_rows
            and tile_array.shape == (rows, cols)
        ):
            raise AssertionError("merger emitted a full-matrix update")
        checksum += float(np.sum(tile_array, dtype=np.float64))
        cursor += tile_array.shape[0]
        tile_count += 1
        # Drop each output tile before requesting the next one.
        del tile_array, tile
    elapsed = time.perf_counter() - started
    if cursor != rows:
        raise AssertionError(f"benchmark merged {cursor} of {rows} rows")
    peak_after = _peak_rss_mib()
    peak_increment = max(0.0, peak_after - peak_before)
    full_update_mib = rows * cols * np.dtype(np.float32).itemsize / (1024.0 * 1024.0)
    if assert_no_full_update_allocation and rows > tile_rows:
        # A dense FP32 update would add roughly full_update_mib of resident
        # memory. Leave headroom for BLAS/runtime bookkeeping while ensuring
        # the requested 8192x4096 benchmark cannot hide such an allocation.
        allowed_increment = max(16.0, full_update_mib * 0.5)
        if peak_increment > allowed_increment:
            raise AssertionError(
                "peak RSS suggests a full update allocation: "
                f"increment {peak_increment:.1f} MiB exceeds {allowed_increment:.1f} MiB"
            )

    return {
        "rows": rows,
        "cols": cols,
        "rank": rank,
        "tile_rows": tile_rows,
        "tiles": tile_count,
        "max_tile_rows": max_tile_rows_seen,
        "elapsed_seconds": elapsed,
        "peak_rss_mib": peak_after,
        "peak_rss_increment_mib": peak_increment,
        "dense_update_mib": full_update_mib,
        "checksum": checksum,
        "status": "ok",
    }
