"""Seeded, dependency-free synthetic safetensors checkpoints."""

from __future__ import annotations

import random
import struct
from os import PathLike
from typing import TypeAlias

from .writer import write_safetensors_atomic

SyntheticTensor: TypeAlias = tuple[str, tuple[int, ...], tuple[int | float, ...]]


def generate_checkpoint(
    path: str | PathLike[str], seed: int = 731
) -> dict[str, SyntheticTensor]:
    """Write a small deterministic checkpoint and return its scalar values."""

    if isinstance(seed, bool) or not isinstance(seed, int):
        raise ValueError("seed must be an integer")
    generator = random.Random(seed)
    matrix_shape = (11, 13)
    matrix_values = tuple(generator.uniform(-4.0, 4.0) for _ in range(11 * 13))
    volume_shape = (5, 7, 3)
    volume_values = tuple(generator.randint(-120, 120) for _ in range(5 * 7 * 3))
    bias_shape = (9,)
    bias_values = tuple(generator.uniform(-1.0, 1.0) for _ in range(9))

    tensors: dict[str, SyntheticTensor] = {
        "matrix": ("F32", matrix_shape, matrix_values),
        "volume": ("I16", volume_shape, volume_values),
        "bias": ("F64", bias_shape, bias_values),
    }
    payloads = {
        name: (
            dtype,
            shape,
            struct.pack("<" + {"F32": "f", "I16": "h", "F64": "d"}[dtype] * len(values), *values),
        )
        for name, (dtype, shape, values) in tensors.items()
    }
    write_safetensors_atomic(path, payloads)
    return tensors
