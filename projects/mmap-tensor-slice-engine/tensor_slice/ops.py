"""Bounded-memory casting and reductions over planned safetensors slices.

Supported inputs are F16/F32/F64/BF16, signed and unsigned 8/16/32/64-bit
integers, and BOOL. Floating reductions accumulate in Python double precision.
Integer sum remains exact in Python's arbitrary-precision integer domain.
"""

from __future__ import annotations

from dataclasses import dataclass
import math
import struct
from typing import Any, Iterator

from .plan import SlicePlan, StreamStats, dtype_itemsize, dtype_name, iter_slice_chunks


_STRUCT_FORMATS = {
    "F16": "e",
    "F32": "f",
    "F64": "d",
    "I8": "b",
    "I16": "h",
    "I32": "i",
    "I64": "q",
    "U8": "B",
    "U16": "H",
    "U32": "I",
    "U64": "Q",
    "BOOL": "?",
}


def _decode_one(raw: bytes | bytearray | memoryview, offset: int, name: str) -> int | float | bool:
    if name == "BF16":
        bits = struct.unpack_from("<H", raw, offset)[0] << 16
        return struct.unpack("<f", struct.pack("<I", bits))[0]
    return struct.unpack_from("<" + _STRUCT_FORMATS[name], raw, offset)[0]


def decode_chunk_values(raw: bytes | bytearray | memoryview, dtype: Any) -> tuple[int | float | bool, ...]:
    """Decode one raw chunk for scalar-oracle use; callers should keep it small.

    Streaming operations use ``iter_values`` and decode one value at a time to
    avoid allocating a tuple proportional to the chunk's element count.
    """
    name = dtype_name(dtype)
    itemsize = dtype_itemsize(name)
    if len(raw) % itemsize:
        raise ValueError("chunk length is not aligned to dtype item size")
    return tuple(_decode_one(raw, offset, name) for offset in range(0, len(raw), itemsize))


def iter_values(source: Any, plan: SlicePlan, working_set_bytes: int) -> Iterator[int | float | bool]:
    """Yield selected values in row-major order without materializing the slice."""
    name = dtype_name(plan.info.dtype)
    itemsize = dtype_itemsize(name)
    for raw in iter_slice_chunks(source, plan, working_set_bytes):
        for offset in range(0, len(raw), itemsize):
            yield _decode_one(raw, offset, name)


@dataclass(frozen=True, slots=True)
class ReductionResult:
    """Reduction value and the stream counters collected while computing it."""

    value: int | float | None
    stats: StreamStats


def reduce_slice(source: Any, plan: SlicePlan, operation: str,
                 working_set_bytes: int) -> ReductionResult:
    """Compute sum, mean, min, or max in one pass using bounded input chunks.

    Empty selections produce ``0`` for sum. Mean/min/max on an empty selection
    raise ``ValueError``. Floating NaNs follow Python arithmetic/comparison
    behavior, and integer sums remain exact.
    """
    operation = operation.lower()
    if operation not in {"sum", "mean", "min", "max"}:
        raise ValueError("operation must be one of sum, mean, min, or max")
    stream = iter_slice_chunks(source, plan, working_set_bytes)
    count = 0
    total: int | float = 0
    extremum: int | float | bool | None = None
    name = dtype_name(plan.info.dtype)
    itemsize = dtype_itemsize(name)
    for raw in stream:
        for offset in range(0, len(raw), itemsize):
            value = _decode_one(raw, offset, name)
            count += 1
            if operation in {"sum", "mean"}:
                total += value
            elif extremum is None:
                extremum = value
            elif operation == "min" and value < extremum:
                extremum = value
            elif operation == "max" and value > extremum:
                extremum = value

    if operation == "sum":
        value = total
    elif count == 0:
        raise ValueError(f"{operation} is undefined for an empty selection")
    elif operation == "mean":
        value = total / count
    else:
        value = extremum
    return ReductionResult(value, stream.stats)


def _encode_one(value: int | float | bool, dtype: Any) -> bytes:
    name = dtype_name(dtype)
    if name == "BF16":
        number = float(value)
        try:
            float32 = struct.pack("<f", number)
        except OverflowError:
            float32 = struct.pack("<f", math.copysign(math.inf, number))
        bits = struct.unpack("<I", float32)[0]
        # Round to nearest, ties to even. Preserve a non-zero NaN mantissa.
        rounded = bits + 0x7FFF + ((bits >> 16) & 1)
        upper = (rounded >> 16) & 0xFFFF
        if math.isnan(number) and upper & 0x7F == 0:
            upper |= 0x40
        return struct.pack("<H", upper)
    if name == "BOOL":
        return struct.pack("<?", bool(value))
    if name[0] in "IU":
        width = dtype_itemsize(name) * 8
        signed = name[0] == "I"
        minimum = -(1 << (width - 1)) if signed else 0
        maximum = (1 << (width - (1 if signed else 0))) - 1
        integer = int(value)
        if integer < minimum or integer > maximum:
            raise OverflowError(f"value {integer} is outside the range of {name}")
        return struct.pack("<" + _STRUCT_FORMATS[name], integer)
    number = float(value)
    try:
        return struct.pack("<" + _STRUCT_FORMATS[name], number)
    except OverflowError:
        if name in {"F16", "F32"}:
            return struct.pack("<" + _STRUCT_FORMATS[name], math.copysign(math.inf, number))
        raise


def iter_cast_chunks(source: Any, plan: SlicePlan, target_dtype: Any,
                     working_set_bytes: int) -> Iterator[memoryview]:
    """Yield read-only cast chunks within one combined input/output byte budget."""
    target_name = dtype_name(target_dtype)
    target_size = dtype_itemsize(target_name)
    input_size = dtype_itemsize(plan.info.dtype)
    if (isinstance(working_set_bytes, bool) or not isinstance(working_set_bytes, int)
            or working_set_bytes < input_size + target_size):
        raise ValueError("working set must fit one input and one output element")
    input_limit = max(input_size, (working_set_bytes - target_size) // 2 // input_size * input_size)
    output_limit = (working_set_bytes - input_limit) // 2 // target_size * target_size
    if output_limit == 0:
        for value in iter_values(source, plan, input_size):
            yield memoryview(_encode_one(value, target_name)).toreadonly()
        return

    output = bytearray()
    for value in iter_values(source, plan, input_limit):
        output.extend(_encode_one(value, target_name))
        if len(output) == output_limit:
            chunk = memoryview(output).toreadonly()
            output = bytearray()
            yield chunk
    if output:
        yield memoryview(output).toreadonly()


def cast_slice_bytes(source: Any, plan: SlicePlan, target_dtype: Any,
                     working_set_bytes: int) -> bytes:
    """Return all cast bytes for small selections; use iter_cast_chunks at scale."""
    return b"".join(iter_cast_chunks(source, plan, target_dtype, working_set_bytes))
