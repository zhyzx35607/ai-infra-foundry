"""CPU tiled attention with a stable, blockwise softmax reduction."""

from __future__ import annotations

from dataclasses import dataclass
from math import sqrt
from typing import Any

import numpy as np


@dataclass(frozen=True)
class AllocationStats:
    """Logical storage accounting for a single attention call.

    ``input_bytes`` covers the query, key, and value arrays as supplied by the
    caller; ``output_bytes`` covers the returned array. Score workspace counts
    explicit NumPy score buffers, not allocator internals or the row-sized
    softmax accumulators. The tiled implementation holds at most one score
    buffer at a time.
    """

    input_bytes: int
    output_bytes: int
    peak_score_workspace_shape: tuple[int, int]
    peak_score_workspace_elements: int
    peak_score_workspace_bytes: int
    score_workspace_allocations: int


def _prepare_inputs(
    query: Any,
    key: Any,
    value: Any,
    *,
    key_padding_mask: Any,
) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray | None, bool, np.dtype]:
    q = np.asarray(query)
    k = np.asarray(key)
    v = np.asarray(value)
    if q.ndim not in (2, 3) or k.ndim != q.ndim or v.ndim != q.ndim:
        raise ValueError("query, key, and value must all have rank 2 or all have rank 3")
    if not all(np.issubdtype(array.dtype, np.floating) for array in (q, k, v)):
        raise TypeError("query, key, and value must use floating-point dtypes")
    if q.ndim == 2:
        q, k, v = q[None, ...], k[None, ...], v[None, ...]
        unbatched = True
    else:
        unbatched = False
    if q.shape[0] != k.shape[0] or q.shape[0] != v.shape[0]:
        raise ValueError("query, key, and value batch dimensions must match")
    if q.shape[-1] != k.shape[-1]:
        raise ValueError("query and key feature dimensions must match")
    if k.shape[-2] != v.shape[-2]:
        raise ValueError("key and value sequence dimensions must match")
    if q.shape[-1] == 0:
        raise ValueError("the query/key feature dimension must be nonzero")

    mask: np.ndarray | None = None
    if key_padding_mask is not None:
        raw_mask = np.asarray(key_padding_mask)
        if raw_mask.dtype != np.bool_:
            raise TypeError("key_padding_mask must have boolean dtype (True means masked)")
        if raw_mask.ndim == 1 and raw_mask.shape[0] == k.shape[-2]:
            mask = np.broadcast_to(raw_mask, (q.shape[0], k.shape[-2]))
        elif raw_mask.ndim == 2 and raw_mask.shape == (q.shape[0], k.shape[-2]):
            mask = raw_mask
        else:
            raise ValueError("key_padding_mask must have shape (key_length,) or (batch, key_length)")

    compute_dtype = np.dtype(np.result_type(q.dtype, k.dtype, v.dtype, np.float32))
    if not np.isfinite(q).all() or not np.isfinite(k).all() or not np.isfinite(v).all():
        raise ValueError("query, key, and value must contain only finite values")
    return q, k, v, mask, unbatched, compute_dtype


def _validate_common(query_tile_size: int, key_tile_size: int, scale: float | None, depth: int) -> float:
    for name, size in (("query_tile_size", query_tile_size), ("key_tile_size", key_tile_size)):
        if isinstance(size, bool) or not isinstance(size, (int, np.integer)) or size <= 0:
            raise ValueError(f"{name} must be a positive integer")
    actual_scale = 1.0 / sqrt(depth) if scale is None else float(scale)
    if not np.isfinite(actual_scale):
        raise ValueError("scale must be finite")
    return actual_scale


def _mask_score_tile(
    scores: np.ndarray,
    *,
    batch_index: int,
    query_start: int,
    key_start: int,
    key_length: int,
    causal: bool,
    padding_mask: np.ndarray | None,
) -> None:
    if padding_mask is not None:
        excluded = padding_mask[batch_index, key_start : key_start + scores.shape[1]]
        scores[:, excluded] = -np.inf
    if causal:
        for row in range(scores.shape[0]):
            last_allowed = query_start + row
            first_masked = last_allowed + 1
            if first_masked < key_length:
                local_first_masked = max(0, first_masked - key_start)
                if local_first_masked < scores.shape[1]:
                    scores[row, local_first_masked:] = -np.inf


def tiled_attention(
    query: Any,
    key: Any,
    value: Any,
    *,
    query_tile_size: int = 64,
    key_tile_size: int = 64,
    causal: bool = False,
    key_padding_mask: Any = None,
    scale: float | None = None,
    return_stats: bool = False,
) -> np.ndarray | tuple[np.ndarray, AllocationStats]:
    """Compute exact dense attention without a full sequence score matrix.

    Inputs may have shape ``(sequence, feature)`` or
    ``(batch, sequence, feature)``. The default scale is ``1 / sqrt(depth)``.
    A boolean key-padding mask uses ``True`` for excluded keys and may be
    shared across the batch. Causal masking uses the top-left convention
    ``key_index <= query_index``. A query row with no visible keys returns 0.

    The online reduction carries a running maximum ``m``, normalizer ``l``,
    and weighted-value accumulator ``a``. Each key tile rescales the previous
    state to the new maximum before adding the current tile's contribution.
    """
    q, k, v, padding, unbatched, dtype = _prepare_inputs(
        query, key, value, key_padding_mask=key_padding_mask
    )
    actual_scale = _validate_common(query_tile_size, key_tile_size, scale, q.shape[-1])
    batch, query_length, _ = q.shape
    key_length, value_depth = k.shape[-2], v.shape[-1]
    output = np.zeros((batch, query_length, value_depth), dtype=dtype)
    input_bytes = int(q.nbytes + k.nbytes + v.nbytes)

    peak_shape = (0, 0)
    score_allocations = 0
    for batch_index in range(batch):
        for query_start in range(0, query_length, query_tile_size):
            query_stop = min(query_start + query_tile_size, query_length)
            q_tile = q[batch_index, query_start:query_stop].astype(dtype, copy=False)
            rows = query_stop - query_start
            running_max = np.full(rows, -np.inf, dtype=dtype)
            normalizer = np.zeros(rows, dtype=dtype)
            accumulator = np.zeros((rows, value_depth), dtype=dtype)

            for key_start in range(0, key_length, key_tile_size):
                key_stop = min(key_start + key_tile_size, key_length)
                k_tile = k[batch_index, key_start:key_stop].astype(dtype, copy=False)
                v_tile = v[batch_index, key_start:key_stop].astype(dtype, copy=False)
                scores = q_tile @ k_tile.T
                scores *= actual_scale
                score_allocations += 1
                peak_shape = (max(peak_shape[0], scores.shape[0]), max(peak_shape[1], scores.shape[1]))
                _mask_score_tile(
                    scores,
                    batch_index=batch_index,
                    query_start=query_start,
                    key_start=key_start,
                    key_length=key_length,
                    causal=causal,
                    padding_mask=padding,
                )
                if np.isnan(scores).any() or np.isposinf(scores).any():
                    raise FloatingPointError("score computation overflowed; choose a safer input scale")

                block_max = np.max(scores, axis=1)
                updated_max = np.maximum(running_max, block_max)
                alpha = np.zeros(rows, dtype=dtype)
                old_has_values = np.isfinite(running_max)
                alpha[old_has_values] = np.exp(
                    running_max[old_has_values] - updated_max[old_has_values]
                )

                # Reuse the sole score-sized buffer for normalized exponentials.
                # Fully masked rows stay at -inf and exponentiate to zero.
                has_values = np.isfinite(updated_max)
                np.subtract(scores, updated_max[:, None], out=scores, where=has_values[:, None])
                np.exp(scores, out=scores)
                normalizer *= alpha
                normalizer += np.sum(scores, axis=1)
                accumulator *= alpha[:, None]
                accumulator += scores @ v_tile
                running_max = updated_max

            has_output = normalizer > 0
            if np.any(has_output):
                output[batch_index, query_start:query_stop][has_output] = (
                    accumulator[has_output] / normalizer[has_output, None]
                )

    result = output[0] if unbatched else output
    if not return_stats:
        return result
    elements = int(peak_shape[0] * peak_shape[1])
    stats = AllocationStats(
        input_bytes=input_bytes,
        output_bytes=int(result.nbytes),
        peak_score_workspace_shape=peak_shape,
        peak_score_workspace_elements=elements,
        peak_score_workspace_bytes=elements * dtype.itemsize,
        score_workspace_allocations=score_allocations,
    )
    return result, stats


def dense_attention(
    query: Any,
    key: Any,
    value: Any,
    *,
    causal: bool = False,
    key_padding_mask: Any = None,
    scale: float | None = None,
    return_stats: bool = False,
) -> np.ndarray | tuple[np.ndarray, AllocationStats]:
    """Numerically stable dense reference implementation.

    Unlike :func:`tiled_attention`, this intentionally materializes one full
    ``query_length x key_length`` score buffer per batch item.
    """
    q, k, v, padding, unbatched, dtype = _prepare_inputs(
        query, key, value, key_padding_mask=key_padding_mask
    )
    actual_scale = _validate_common(1, 1, scale, q.shape[-1])
    batch, query_length, _ = q.shape
    key_length, value_depth = k.shape[-2], v.shape[-1]
    output = np.zeros((batch, query_length, value_depth), dtype=dtype)
    input_bytes = int(q.nbytes + k.nbytes + v.nbytes)
    score_allocations = 0

    for batch_index in range(batch):
        if query_length == 0 or key_length == 0:
            continue
        scores = q[batch_index].astype(dtype, copy=False) @ k[batch_index].astype(dtype, copy=False).T
        scores *= actual_scale
        score_allocations += 1
        _mask_score_tile(
            scores,
            batch_index=batch_index,
            query_start=0,
            key_start=0,
            key_length=key_length,
            causal=causal,
            padding_mask=padding,
        )
        if np.isnan(scores).any() or np.isposinf(scores).any():
            raise FloatingPointError("score computation overflowed; choose a safer input scale")
        row_max = np.max(scores, axis=1)
        has_values = np.isfinite(row_max)
        np.subtract(scores, row_max[:, None], out=scores, where=has_values[:, None])
        np.exp(scores, out=scores)
        normalizer = np.sum(scores, axis=1)
        np.divide(scores, normalizer[:, None], out=scores, where=normalizer[:, None] > 0)
        output[batch_index] = scores @ v[batch_index].astype(dtype, copy=False)

    result = output[0] if unbatched else output
    if not return_stats:
        return result
    shape = (query_length, key_length) if score_allocations else (0, 0)
    elements = int(shape[0] * shape[1])
    stats = AllocationStats(
        input_bytes=input_bytes,
        output_bytes=int(result.nbytes),
        peak_score_workspace_shape=shape,
        peak_score_workspace_elements=elements,
        peak_score_workspace_bytes=elements * dtype.itemsize,
        score_workspace_allocations=score_allocations,
    )
    return result, stats


__all__ = ["AllocationStats", "dense_attention", "tiled_attention"]
