"""Deterministic adversarial inputs for the tiled attention reference kernel."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Iterator

import numpy as np


@dataclass(frozen=True)
class AttentionWorkload:
    """One batch of attention inputs and its masking configuration."""

    query: np.ndarray
    key: np.ndarray
    value: np.ndarray
    causal: bool = False
    key_padding_mask: np.ndarray | None = None
    scale: float | None = None
    name: str = "adversarial"


def make_adversarial_workload(
    *,
    seed: int = 0,
    dtype: str | np.dtype = "float64",
    query_length: int = 37,
    key_length: int = 35,
    head_dim: int = 24,
    value_dim: int = 13,
    batch_size: int = 2,
    causal: bool = False,
    padding_rate: float = 0.15,
    extreme_logits: bool = True,
    name: str = "adversarial",
) -> AttentionWorkload:
    """Create finite inputs with optional large-magnitude logits and padding.

    Lengths default to values that do not divide typical query or key tile
    sizes.  With causal masking and padding enabled, key zero is masked so
    query row zero is fully masked; the tiled and dense implementations must
    both return an all-zero vector for it.
    """

    dimensions = (query_length, key_length, head_dim, value_dim, batch_size)
    if any(int(size) <= 0 for size in dimensions):
        raise ValueError("sequence lengths, feature dimensions, and batch size must be positive")
    if not 0.0 <= padding_rate <= 1.0:
        raise ValueError("padding_rate must be between 0 and 1")
    numpy_dtype = np.dtype(dtype)
    if numpy_dtype.kind != "f":
        raise TypeError("dtype must be a floating-point NumPy dtype")

    rng = np.random.default_rng(seed)
    query = rng.standard_normal((batch_size, query_length, head_dim)).astype(numpy_dtype)
    key = rng.standard_normal((batch_size, key_length, head_dim)).astype(numpy_dtype)
    value = rng.standard_normal((batch_size, key_length, value_dim)).astype(numpy_dtype)
    if extreme_logits:
        # This yields logits with magnitudes in the hundreds for common head
        # dimensions, while remaining finite in float32 and float64.
        query *= 8.0
        key *= 8.0

    padding_mask = None
    if padding_rate > 0.0:
        padding_mask = rng.random((batch_size, key_length)) < padding_rate
        if key_length > 1 and padding_rate < 1.0:
            # Ensure at least one usable key per batch, and make the first
            # causal query fully masked to exercise the zero-row definition.
            padding_mask[:, -1] = False
            if causal:
                padding_mask[:, 0] = True

    return AttentionWorkload(
        query=query,
        key=key,
        value=value,
        causal=causal,
        key_padding_mask=padding_mask,
        name=name,
    )


def generate_adversarial_workloads(
    *, seed: int = 0, dtype: str | np.dtype = "float64"
) -> Iterator[AttentionWorkload]:
    """Yield a compact workload suite spanning the key mask combinations."""

    yield make_adversarial_workload(
        seed=seed,
        dtype=dtype,
        query_length=37,
        key_length=35,
        causal=False,
        padding_rate=0.0,
        name="uneven-unmasked-extreme",
    )
    yield make_adversarial_workload(
        seed=seed + 1,
        dtype=dtype,
        query_length=29,
        key_length=31,
        causal=True,
        padding_rate=0.2,
        name="causal-plus-padding",
    )
    yield make_adversarial_workload(
        seed=seed + 2,
        dtype=dtype,
        query_length=23,
        key_length=19,
        causal=False,
        padding_rate=1.0,
        name="fully-padded",
    )
