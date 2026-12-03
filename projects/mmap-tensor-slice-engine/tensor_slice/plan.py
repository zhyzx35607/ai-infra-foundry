"""Checked planning and bounded-memory streaming for rectangular tensor slices.

Bounds are half-open ``(start, stop)`` pairs in row-major axis order. The
planner emits maximal contiguous byte ranges as a lazy reusable sequence, so a
selection with many rows does not require a list of spans in memory.
"""

from __future__ import annotations

from collections.abc import Iterator, Sequence
from dataclasses import dataclass
from itertools import product
import sys
from typing import Any


_DTYPE_SIZES = {
    "F16": 2,
    "F32": 4,
    "F64": 8,
    "BF16": 2,
    "I8": 1,
    "I16": 2,
    "I32": 4,
    "I64": 8,
    "U8": 1,
    "U16": 2,
    "U32": 4,
    "U64": 8,
    "BOOL": 1,
}


def dtype_name(dtype: Any) -> str:
    """Return the canonical safetensors dtype spelling for a string or enum."""
    if isinstance(dtype, str):
        name = dtype
    else:
        name = getattr(dtype, "name", None)
        if not isinstance(name, str):
            name = str(dtype)
    name = name.upper()
    if name not in _DTYPE_SIZES:
        raise ValueError(f"unsupported dtype {name!r}")
    return name


def dtype_itemsize(dtype: Any) -> int:
    """Return the byte width for a supported dense numeric dtype."""
    return _DTYPE_SIZES[dtype_name(dtype)]


def _checked_product(values: Sequence[int], *, label: str) -> int:
    result = 1
    for value in values:
        if value < 0:
            raise ValueError(f"{label} contains a negative dimension")
        if value and result > sys.maxsize // value:
            raise OverflowError(f"{label} exceeds the supported address range")
        result *= value
    return result


@dataclass(frozen=True, slots=True)
class ByteSpan:
    """A half-open absolute file byte range for selected tensor data."""

    start: int
    stop: int

    @property
    def length(self) -> int:
        return self.stop - self.start


class _SpanSequence(Sequence[ByteSpan]):
    """Generate maximal row-major spans without materializing them."""

    __slots__ = ("_info", "_shape", "_bounds", "_itemsize", "_run_axis", "_count", "_span_length")

    def __init__(self, info: Any, shape: tuple[int, ...], bounds: tuple[tuple[int, int], ...], itemsize: int):
        self._info = info
        self._shape = shape
        self._bounds = bounds
        self._itemsize = itemsize
        extents = tuple(stop - start for start, stop in bounds)

        if any(extent == 0 for extent in extents):
            self._run_axis = len(shape)
            self._count = 0
            self._span_length = 0
            return
        if not shape:
            self._run_axis = 0
            self._count = 1
            self._span_length = itemsize
            return

        run_axis = len(shape) - 1
        while run_axis > 0 and bounds[run_axis] == (0, shape[run_axis]):
            run_axis -= 1
        self._run_axis = run_axis
        self._count = _checked_product(extents[:run_axis], label="span count")
        self._span_length = _checked_product(extents[run_axis:], label="span length") * itemsize

    def __len__(self) -> int:
        return self._count

    def __iter__(self) -> Iterator[ByteSpan]:
        if self._count == 0:
            return
        if not self._shape:
            yield ByteSpan(self._info.data_start, self._info.data_start + self._itemsize)
            return

        axis = self._run_axis
        outer_ranges = (range(*self._bounds[index]) for index in range(axis))
        strides = [0] * len(self._shape)
        stride = self._itemsize
        for index in range(len(self._shape) - 1, -1, -1):
            strides[index] = stride
            stride *= self._shape[index]
        base = self._info.data_start + self._bounds[axis][0] * strides[axis]
        for coordinates in product(*outer_ranges):
            relative = sum(coordinate * strides[index] for index, coordinate in enumerate(coordinates))
            start = base + relative
            yield ByteSpan(start, start + self._span_length)

    def __getitem__(self, index: int | slice) -> ByteSpan | tuple[ByteSpan, ...]:
        if isinstance(index, slice):
            start, stop, step = index.indices(self._count)
            return tuple(self[position] for position in range(start, stop, step))
        if index < 0:
            index += self._count
        if index < 0 or index >= self._count:
            raise IndexError("span index out of range")
        if not self._shape:
            return ByteSpan(self._info.data_start, self._info.data_start + self._itemsize)

        axis = self._run_axis
        outer_shape = tuple(stop - start for start, stop in self._bounds[:axis])
        coordinates = []
        remainder = index
        for extent in reversed(outer_shape):
            coordinates.append(remainder % extent)
            remainder //= extent
        coordinates.reverse()
        strides = [0] * len(self._shape)
        stride = self._itemsize
        for position in range(len(self._shape) - 1, -1, -1):
            strides[position] = stride
            stride *= self._shape[position]
        start = self._info.data_start + self._bounds[axis][0] * strides[axis]
        start += sum((self._bounds[position][0] + coordinate) * strides[position]
                     for position, coordinate in enumerate(coordinates))
        return ByteSpan(start, start + self._span_length)


@dataclass(frozen=True, slots=True)
class SlicePlan:
    """Compact plan for a checked rectangular selection."""

    info: Any
    bounds: tuple[tuple[int, int], ...]
    spans: Sequence[ByteSpan]
    selected_bytes: int

    @property
    def bytes_visited(self) -> int:
        """Logical payload bytes read when the complete selection is streamed."""
        return self.selected_bytes


def plan_slice(info: Any, bounds: Sequence[tuple[int, int]]) -> SlicePlan:
    """Plan a row-major rectangular selection with checked metadata arithmetic.

    Each pair is a non-negative, half-open interval bounded by its axis size.
    The returned span sequence is lazy and can be iterated repeatedly.
    """
    try:
        shape = tuple(info.shape)
        data_start = info.data_start
        data_end = info.data_end
    except (AttributeError, TypeError) as error:
        raise TypeError("info must expose shape, data_start, and data_end") from error
    if len(bounds) != len(shape):
        raise ValueError(f"expected {len(shape)} axis bounds, received {len(bounds)}")

    normalized_shape: list[int] = []
    for dimension in shape:
        if isinstance(dimension, bool) or not isinstance(dimension, int) or dimension < 0:
            raise ValueError("tensor shape must contain non-negative integers")
        normalized_shape.append(dimension)
    shape = tuple(normalized_shape)

    normalized_bounds: list[tuple[int, int]] = []
    for axis, (pair, dimension) in enumerate(zip(bounds, shape)):
        if len(pair) != 2:
            raise ValueError(f"axis {axis} bound must contain start and stop")
        start, stop = pair
        if (isinstance(start, bool) or isinstance(stop, bool)
                or not isinstance(start, int) or not isinstance(stop, int)):
            raise TypeError(f"axis {axis} bounds must be integers")
        if start < 0 or stop < start or stop > dimension:
            raise ValueError(f"axis {axis} bound {(start, stop)} is outside [0, {dimension}]")
        normalized_bounds.append((start, stop))
    bounds_tuple = tuple(normalized_bounds)

    itemsize = dtype_itemsize(info.dtype)
    if (isinstance(data_start, bool) or isinstance(data_end, bool)
            or not isinstance(data_start, int) or not isinstance(data_end, int)
            or data_start < 0 or data_end < data_start or data_end > sys.maxsize):
        raise ValueError("tensor data offsets are outside the supported address range")
    element_count = _checked_product(shape, label="tensor element count")
    byte_length = element_count * itemsize
    if byte_length > sys.maxsize or data_start > sys.maxsize - byte_length:
        raise OverflowError("tensor byte range exceeds the supported address range")
    if data_end - data_start != byte_length:
        raise ValueError("tensor shape and dtype do not match its data byte range")

    extents = tuple(stop - start for start, stop in bounds_tuple)
    selected_bytes = _checked_product(extents, label="selected element count") * itemsize
    spans = _SpanSequence(info, shape, bounds_tuple, itemsize)
    return SlicePlan(info, bounds_tuple, spans, selected_bytes)


@dataclass(slots=True)
class StreamStats:
    """Counters maintained by a completed or partially consumed stream."""

    selected_bytes: int = 0
    bytes_visited: int = 0
    chunks: int = 0
    max_chunk_bytes: int = 0


class _ChunkStream(Iterator[bytes]):
    __slots__ = ("_source", "_plan", "_budget", "_itemsize", "_spans", "_span", "_position", "stats")

    def __init__(self, source: Any, plan: SlicePlan, working_set_bytes: int, stats: StreamStats | None):
        if isinstance(working_set_bytes, bool) or not isinstance(working_set_bytes, int) or working_set_bytes <= 0:
            raise ValueError("working_set_bytes must be a positive integer")
        self._source = source
        self._plan = plan
        self._itemsize = dtype_itemsize(plan.info.dtype)
        if working_set_bytes < self._itemsize:
            raise ValueError("working set must fit at least one tensor element")
        self._budget = working_set_bytes // self._itemsize * self._itemsize
        self._spans = iter(plan.spans)
        self._span: ByteSpan | None = None
        self._position = 0
        self.stats = stats if stats is not None else StreamStats()
        self.stats.selected_bytes = plan.selected_bytes
        self.stats.bytes_visited = 0
        self.stats.chunks = 0
        self.stats.max_chunk_bytes = 0

    def __iter__(self) -> _ChunkStream:
        return self

    def __next__(self) -> bytes:
        while True:
            if self._span is None or self._position >= self._span.stop:
                self._span = next(self._spans)
                self._position = self._span.start
            amount = min(self._budget, self._span.stop - self._position)
            relative_offset = self._position - self._plan.info.data_start
            raw = self._source.read_span(self._plan.info, relative_offset, amount)
            chunk = bytes(raw)
            if len(chunk) != amount:
                raise OSError(f"short tensor read: expected {amount} bytes, received {len(chunk)}")
            self._position += amount
            self.stats.bytes_visited += amount
            self.stats.chunks += 1
            self.stats.max_chunk_bytes = max(self.stats.max_chunk_bytes, amount)
            return chunk


def iter_slice_chunks(source: Any, plan: SlicePlan, working_set_bytes: int,
                      stats: StreamStats | None = None) -> _ChunkStream:
    """Return an iterable of raw selected chunks, each at most the byte budget.

    The returned stream exposes mutable counters at ``stream.stats``. Counters
    are updated as chunks are consumed and report logical selected payload reads.
    """
    return _ChunkStream(source, plan, working_set_bytes, stats)
