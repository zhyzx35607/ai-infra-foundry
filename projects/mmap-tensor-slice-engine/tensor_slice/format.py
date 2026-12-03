"""Safetensors dtype definitions and checked tensor metadata."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Final


MAX_SAFE_INTEGER: Final = (1 << 63) - 1


@dataclass(frozen=True, slots=True)
class DType:
    """A supported safetensors dtype and its little-endian scalar encoding."""

    name: str
    itemsize: int
    struct_code: str


DTYPES: Final[dict[str, DType]] = {
    "BOOL": DType("BOOL", 1, "?"),
    "U8": DType("U8", 1, "B"),
    "I8": DType("I8", 1, "b"),
    "U16": DType("U16", 2, "H"),
    "I16": DType("I16", 2, "h"),
    "U32": DType("U32", 4, "I"),
    "I32": DType("I32", 4, "i"),
    "U64": DType("U64", 8, "Q"),
    "I64": DType("I64", 8, "q"),
    "F16": DType("F16", 2, "e"),
    "BF16": DType("BF16", 2, "H"),
    "F32": DType("F32", 4, "f"),
    "F64": DType("F64", 8, "d"),
}


@dataclass(frozen=True, slots=True)
class TensorInfo:
    """Validated metadata for one dense, contiguous tensor in a file.

    ``data_start`` and ``data_end`` are absolute byte positions in the source
    file. ``dtype`` is the dtype name used in the safetensors header.
    """

    name: str
    dtype: str
    shape: tuple[int, ...]
    data_start: int
    data_end: int

    @property
    def itemsize(self) -> int:
        return DTYPES[self.dtype].itemsize

    @property
    def nbytes(self) -> int:
        return self.data_end - self.data_start

    @property
    def numel(self) -> int:
        count = 1
        for dimension in self.shape:
            count *= dimension
        return count


def checked_shape_nbytes(shape: tuple[int, ...], dtype: str) -> int:
    """Return the byte size of a shape, rejecting invalid or excessive sizes."""

    try:
        type_info = DTYPES[dtype]
    except KeyError as exc:
        raise ValueError(f"unsupported safetensors dtype {dtype!r}") from exc

    elements = 1
    for dimension in shape:
        if isinstance(dimension, bool) or not isinstance(dimension, int):
            raise ValueError("shape dimensions must be integers")
        if dimension < 0:
            raise ValueError("shape dimensions cannot be negative")
        if dimension > MAX_SAFE_INTEGER:
            raise ValueError("shape dimension exceeds the supported range")
        if dimension and elements > MAX_SAFE_INTEGER // dimension:
            raise ValueError("tensor element count exceeds the supported range")
        elements *= dimension

    if elements > MAX_SAFE_INTEGER // type_info.itemsize:
        raise ValueError("tensor byte size exceeds the supported range")
    return elements * type_info.itemsize
