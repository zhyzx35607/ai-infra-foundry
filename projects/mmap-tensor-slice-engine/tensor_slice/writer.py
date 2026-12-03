"""Atomic safetensors writers for in-memory and streamed tensor payloads."""

from __future__ import annotations

import json
import os
import tempfile
from pathlib import Path
from typing import Iterable, Mapping

from .format import DTYPES, MAX_SAFE_INTEGER, checked_shape_nbytes


def _header_bytes(
    entries: list[tuple[str, str, tuple[int, ...], int]],
) -> bytes:
    header: dict[str, object] = {}
    offset = 0
    for name, dtype, shape, nbytes in entries:
        header[name] = {
            "dtype": dtype,
            "shape": list(shape),
            "data_offsets": [offset, offset + nbytes],
        }
        offset += nbytes
    encoded = json.dumps(header, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    padding = (-len(encoded)) % 8
    return encoded + b" " * padding


def write_safetensors_stream_atomic(
    path: str | os.PathLike[str],
    tensors: Mapping[str, tuple[str, tuple[int, ...], Iterable[bytes]]],
) -> None:
    """Write tensor chunk streams to a same-directory temporary file atomically.

    The header is built from validated shapes before any payload is consumed.
    Every stream must yield bytes-like chunks whose total length exactly
    matches the declared dtype and shape. On failure, the destination is left
    intact and the temporary file is removed.
    """

    destination = Path(path)
    prepared: list[tuple[str, str, tuple[int, ...], Iterable[bytes], int]] = []
    seen_names: set[str] = set()
    total_bytes = 0
    for name, value in tensors.items():
        if not isinstance(name, str) or not name or name == "__metadata__":
            raise ValueError("tensor names must be non-empty and cannot be __metadata__")
        if name in seen_names:
            raise ValueError(f"duplicate tensor name {name!r}")
        seen_names.add(name)
        if not isinstance(value, tuple) or len(value) != 3:
            raise ValueError(f"tensor {name!r} must be (dtype, shape, chunk_iterable)")
        dtype, raw_shape, chunks = value
        if not isinstance(dtype, str) or dtype not in DTYPES:
            raise ValueError(f"tensor {name!r} has unsupported dtype {dtype!r}")
        if not isinstance(raw_shape, tuple):
            raise ValueError(f"tensor {name!r} shape must be a tuple")
        shape = tuple(raw_shape)
        nbytes = checked_shape_nbytes(shape, dtype)
        if not hasattr(chunks, "__iter__"):
            raise ValueError(f"tensor {name!r} payload must be iterable")
        if total_bytes > MAX_SAFE_INTEGER - nbytes:
            raise ValueError("total tensor payload exceeds the supported range")
        total_bytes += nbytes
        prepared.append((name, dtype, shape, chunks, nbytes))

    header = _header_bytes([(name, dtype, shape, size) for name, dtype, shape, _, size in prepared])
    if len(header) > MAX_SAFE_INTEGER:
        raise ValueError("safetensors header exceeds the supported range")

    parent = destination.parent
    if not parent.exists() or not parent.is_dir():
        raise FileNotFoundError(f"destination directory does not exist: {parent}")
    fd, temporary_name = tempfile.mkstemp(prefix=f".{destination.name}.", suffix=".tmp", dir=parent)
    temporary = Path(temporary_name)
    try:
        with os.fdopen(fd, "wb") as output:
            output.write(len(header).to_bytes(8, "little"))
            output.write(header)
            for name, _, _, chunks, expected in prepared:
                written = 0
                for chunk in chunks:
                    if not isinstance(chunk, (bytes, bytearray, memoryview)):
                        raise ValueError(f"tensor {name!r} yielded a non-bytes payload chunk")
                    view = memoryview(chunk).cast("B")
                    if len(view) > expected - written:
                        raise ValueError(f"tensor {name!r} payload exceeds its declared size")
                    output.write(view)
                    written += len(view)
                if written != expected:
                    raise ValueError(
                        f"tensor {name!r} yielded {written} payload bytes, expected {expected}"
                    )
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, destination)
        try:
            directory_fd = os.open(parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        except OSError:
            return
        try:
            os.fsync(directory_fd)
        finally:
            os.close(directory_fd)
    except Exception:
        try:
            temporary.unlink()
        except FileNotFoundError:
            pass
        raise


def write_safetensors_atomic(
    path: str | os.PathLike[str],
    tensors: Mapping[str, tuple[str, tuple[int, ...], bytes]],
) -> None:
    """Atomically write a mapping of tensor names to dtype, shape, and bytes."""

    streams = {
        name: (dtype, shape, (payload,))
        for name, (dtype, shape, payload) in tensors.items()
    }
    write_safetensors_stream_atomic(path, streams)
