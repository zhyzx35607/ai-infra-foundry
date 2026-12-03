"""Memory-bounded numerical primitives for named linear LoRA fusion.

Matrices use the conventional linear-layer orientation ``W[out, in]``.  A
LoRA pair is ``A[rank, in]`` and ``B[out, rank]``, so its contribution is
``scale * (B @ A)``.  :func:`merge_tiles` forms that product for only one row
tile at a time and accumulates in FP32.
"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Iterator
from typing import TypeAlias

import numpy as np


Adapter: TypeAlias = tuple[np.ndarray, np.ndarray, float]
"""A low-rank pair in ``(A, B, scale)`` order."""


def _positive_int(value: object, name: str) -> int:
    if isinstance(value, bool) or not isinstance(value, (int, np.integer)):
        raise TypeError(f"{name} must be an integer")
    result = int(value)
    if result <= 0:
        raise ValueError(f"{name} must be positive")
    return result


def _matrix(value: object, name: str, expected_shape: tuple[int, int] | None = None) -> np.ndarray:
    array = np.asarray(value)
    if array.ndim != 2:
        raise ValueError(f"{name} must be a 2-D matrix, got shape {array.shape}")
    if array.dtype.kind not in "fiu":
        raise TypeError(f"{name} must have a real numeric dtype, got {array.dtype}")
    if expected_shape is not None and array.shape != expected_shape:
        raise ValueError(f"{name} has shape {array.shape}; expected {expected_shape}")
    # Factors are small compared with the base matrix and are kept in FP32 for
    # every tile so all intermediate and accumulated values use one dtype.
    return np.asarray(array, dtype=np.float32)


def _normalize_adapters(
    adapters: Iterable[Adapter], rows: int, cols: int
) -> tuple[Adapter, ...]:
    normalized: list[Adapter] = []
    try:
        iterator = iter(adapters)
    except TypeError as exc:
        raise TypeError("adapters must be an iterable of (A, B, scale) triples") from exc

    for index, adapter in enumerate(iterator):
        try:
            a_value, b_value, scale_value = adapter
        except (TypeError, ValueError) as exc:
            raise ValueError(
                f"adapter {index} must be an (A, B, scale) triple"
            ) from exc

        a = _matrix(a_value, f"adapter {index} A")
        b = _matrix(b_value, f"adapter {index} B")
        if a.shape[1] != cols:
            raise ValueError(
                f"adapter {index} A has input width {a.shape[1]}; expected {cols}"
            )
        if b.shape[0] != rows:
            raise ValueError(
                f"adapter {index} B has output width {b.shape[0]}; expected {rows}"
            )
        if a.shape[0] <= 0 or b.shape[1] <= 0 or a.shape[0] != b.shape[1]:
            raise ValueError(
                f"adapter {index} rank mismatch: A is {a.shape}, B is {b.shape}"
            )
        try:
            scale64 = float(scale_value)
        except (TypeError, ValueError, OverflowError) as exc:
            raise TypeError(f"adapter {index} scale must be a finite real number") from exc
        if not np.isfinite(scale64):
            raise ValueError(f"adapter {index} scale must be finite")
        with np.errstate(over="ignore", invalid="ignore"):
            scale = np.float32(scale64)
        if not np.isfinite(scale):
            raise ValueError(f"adapter {index} scale is outside the FP32 range")
        normalized.append((a, b, float(scale)))
    return tuple(normalized)


def merge_tiles(
    shape: tuple[int, int],
    read_base_rows: Callable[[int, int], np.ndarray],
    adapters: Iterable[Adapter],
    tile_rows: int,
) -> Iterator[tuple[int, np.ndarray]]:
    """Yield FP32 rows of ``W + sum(scale * B @ A)``.

    ``read_base_rows(start, stop)`` must return exactly the requested base
    slice with shape ``(stop - start, shape[1])``. Adapters are validated
    before the first base read. The result contains one output tile at a time;
    no full ``shape``-sized LoRA update is allocated.

    Yields ``(start_row, tile)`` in increasing row order. The final tile can
    be shorter than ``tile_rows``.
    """

    if not isinstance(shape, (tuple, list)) or len(shape) != 2:
        raise ValueError("shape must contain exactly (output_rows, input_cols)")
    rows = _positive_int(shape[0], "output_rows")
    cols = _positive_int(shape[1], "input_cols")
    tile_rows = _positive_int(tile_rows, "tile_rows")
    if not callable(read_base_rows):
        raise TypeError("read_base_rows must be callable")
    normalized = _normalize_adapters(adapters, rows, cols)

    for start in range(0, rows, tile_rows):
        stop = min(start + tile_rows, rows)
        base_tile = _matrix(
            read_base_rows(start, stop),
            f"base rows [{start}:{stop}]",
            (stop - start, cols),
        )
        # Own the output buffer: callers may return a read-only memory map or
        # a view into a larger tensor, neither of which should be modified.
        output = np.array(base_tile, dtype=np.float32, copy=True)
        for a, b, scale in normalized:
            if scale == 0.0:
                continue
            # This is the only dense update temporary, and its leading
            # dimension is bounded by the requested row tile.
            update = b[start:stop] @ a
            np.multiply(update, np.float32(scale), out=update)
            np.add(output, update, out=output)
        yield start, output


def dense_reference(base: np.ndarray, adapters: Iterable[Adapter]) -> np.ndarray:
    """Return a simple full-matrix FP32 reference for small verification cases.

    This intentionally materializes dense products and is suitable for tests
    and the CLI's randomized verifier, not production checkpoint merging.
    """

    base32 = _matrix(base, "base")
    rows, cols = base32.shape
    if rows <= 0 or cols <= 0:
        raise ValueError("base must have positive dimensions")
    normalized = _normalize_adapters(adapters, rows, cols)
    result = np.array(base32, dtype=np.float32, copy=True)
    for a, b, scale in normalized:
        if scale != 0.0:
            result += np.float32(scale) * (b @ a)
    return result
