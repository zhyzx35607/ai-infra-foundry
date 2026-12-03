"""Bounded-header, read-only memory-mapped safetensors access."""

from __future__ import annotations

import json
import mmap
import os
import struct
from pathlib import Path
from typing import Any

from .format import DTYPES, MAX_SAFE_INTEGER, TensorInfo, checked_shape_nbytes


DEFAULT_MAX_HEADER_BYTES = 64 * 1024 * 1024
_HEADER_LENGTH = struct.Struct("<Q")


def _reject_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON object key {key!r}")
        result[key] = value
    return result


class MappedSafetensors:
    """Open a safetensors file with a bounded JSON header and a read-only map.

    Tensor payloads are never read wholesale by this class. ``read_span``
    copies only the requested range from the read-only mapping and returns
    ``bytes``, so callers can safely retain a chunk after closing the file.
    """

    def __init__(
        self,
        path: str | os.PathLike[str],
        max_header_bytes: int = DEFAULT_MAX_HEADER_BYTES,
    ) -> None:
        if isinstance(max_header_bytes, bool) or not isinstance(max_header_bytes, int):
            raise ValueError("max_header_bytes must be an integer")
        if max_header_bytes <= 0 or max_header_bytes > MAX_SAFE_INTEGER:
            raise ValueError("max_header_bytes must be a positive supported integer")

        self.path = Path(path)
        self.max_header_bytes = max_header_bytes
        self.tensors: dict[str, TensorInfo] = {}
        self._file = self.path.open("rb")
        self._mapping: mmap.mmap | None = None
        self._closed = False
        try:
            self.tensors = self._parse_header()
            self._mapping = mmap.mmap(
                self._file.fileno(), length=0, access=mmap.ACCESS_READ
            )
        except Exception:
            self._file.close()
            self._closed = True
            raise

    def _parse_header(self) -> dict[str, TensorInfo]:
        file_size = os.fstat(self._file.fileno()).st_size
        if file_size > MAX_SAFE_INTEGER:
            raise ValueError("safetensors file exceeds the supported offset range")
        if file_size < _HEADER_LENGTH.size:
            raise ValueError("file is too short to contain a safetensors header")

        prefix = self._file.read(_HEADER_LENGTH.size)
        if len(prefix) != _HEADER_LENGTH.size:
            raise ValueError("truncated safetensors header length")
        header_length = _HEADER_LENGTH.unpack(prefix)[0]
        if header_length == 0:
            raise ValueError("safetensors header cannot be empty")
        if header_length > self.max_header_bytes:
            raise ValueError(
                f"safetensors header length {header_length} exceeds configured limit "
                f"{self.max_header_bytes}"
            )
        if header_length > file_size - _HEADER_LENGTH.size:
            raise ValueError("safetensors header extends past end of file")

        raw_header = self._file.read(header_length)
        if len(raw_header) != header_length:
            raise ValueError("truncated safetensors header")
        try:
            decoded = raw_header.decode("utf-8")
            header = json.loads(decoded, object_pairs_hook=_reject_duplicate_keys)
        except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as exc:
            raise ValueError(f"invalid safetensors JSON header: {exc}") from exc
        if not isinstance(header, dict):
            raise ValueError("safetensors header must be a JSON object")

        metadata = header.pop("__metadata__", None)
        if metadata is not None:
            if not isinstance(metadata, dict) or any(
                not isinstance(key, str) or not isinstance(value, str)
                for key, value in metadata.items()
            ):
                raise ValueError("safetensors __metadata__ must map strings to strings")

        data_start = _HEADER_LENGTH.size + header_length
        if data_start > MAX_SAFE_INTEGER:
            raise ValueError("safetensors data section exceeds the supported offset range")
        payload_size = file_size - data_start
        parsed: dict[str, TensorInfo] = {}
        relative_ranges: list[tuple[int, int, str]] = []

        for name, entry in header.items():
            if not isinstance(name, str) or not name:
                raise ValueError("tensor names must be non-empty strings")
            if not isinstance(entry, dict):
                raise ValueError(f"metadata for tensor {name!r} must be an object")
            if set(entry) != {"dtype", "shape", "data_offsets"}:
                raise ValueError(f"tensor {name!r} has invalid metadata fields")

            dtype = entry["dtype"]
            if not isinstance(dtype, str) or dtype not in DTYPES:
                raise ValueError(f"tensor {name!r} has unsupported dtype {dtype!r}")

            raw_shape = entry["shape"]
            if not isinstance(raw_shape, list):
                raise ValueError(f"tensor {name!r} shape must be a JSON array")
            shape = tuple(raw_shape)
            expected_size = checked_shape_nbytes(shape, dtype)

            offsets = entry["data_offsets"]
            if (
                not isinstance(offsets, list)
                or len(offsets) != 2
                or any(isinstance(value, bool) or not isinstance(value, int) for value in offsets)
            ):
                raise ValueError(f"tensor {name!r} data_offsets must be two integers")
            start, end = offsets
            if start < 0 or end < start or end > MAX_SAFE_INTEGER:
                raise ValueError(f"tensor {name!r} has invalid data offsets")
            if end > payload_size:
                raise ValueError(f"tensor {name!r} data offsets extend past end of file")
            if end - start != expected_size:
                raise ValueError(
                    f"tensor {name!r} data size {end - start} does not match shape and dtype "
                    f"({expected_size})"
                )

            parsed[name] = TensorInfo(
                name=name,
                dtype=dtype,
                shape=shape,
                data_start=data_start + start,
                data_end=data_start + end,
            )
            relative_ranges.append((start, end, name))

        cursor = 0
        for start, end, name in sorted(relative_ranges):
            if start != cursor:
                kind = "overlap" if start < cursor else "gap"
                raise ValueError(f"safetensors payload has a {kind} before tensor {name!r}")
            cursor = end
        if cursor != payload_size:
            raise ValueError("safetensors payload contains unreferenced trailing bytes")

        return parsed

    def read_span(self, info: TensorInfo, relative_offset: int, length: int) -> bytes:
        """Read a bounded byte span from a validated tensor payload."""

        if self._closed or self._mapping is None:
            raise ValueError("safetensors file is closed")
        if not isinstance(info, TensorInfo) or self.tensors.get(info.name) != info:
            raise ValueError("tensor metadata does not belong to this safetensors file")
        if (
            isinstance(relative_offset, bool)
            or not isinstance(relative_offset, int)
            or isinstance(length, bool)
            or not isinstance(length, int)
        ):
            raise ValueError("span offset and length must be integers")
        if relative_offset < 0 or length < 0:
            raise ValueError("span offset and length cannot be negative")
        if relative_offset > info.nbytes or length > info.nbytes - relative_offset:
            raise ValueError("requested span extends past tensor data")
        absolute_start = info.data_start + relative_offset
        absolute_end = absolute_start + length
        return self._mapping[absolute_start:absolute_end]

    def close(self) -> None:
        if self._closed:
            return
        if self._mapping is not None:
            self._mapping.close()
            self._mapping = None
        self._file.close()
        self._closed = True

    def __enter__(self) -> MappedSafetensors:
        if self._closed:
            raise ValueError("cannot re-enter a closed safetensors file")
        return self

    def __exit__(self, exc_type: object, exc: object, traceback: object) -> None:
        self.close()
