"""Bounded safetensors input and streaming output helpers.

The input reader uses ``safe_open`` slices so callers can work a row tile at a
time.  The output writer stages tensor payloads separately, then writes a
standards-compatible safetensors file with a deterministic header and payload
order without assembling a complete tensor in memory.
"""

from __future__ import annotations

import hashlib
import json
import os
import struct
import tempfile
from contextlib import ExitStack
from pathlib import Path
from typing import Iterable, Mapping, Sequence

import numpy as np
from safetensors import safe_open


_FLOAT_CODES = {"F16", "F32", "F64"}
_DTYPE_CODES = {
    "bool": "BOOL",
    "uint8": "U8",
    "int8": "I8",
    "int16": "I16",
    "int32": "I32",
    "int64": "I64",
    "float16": "F16",
    "bfloat16": "BF16",
    "float32": "F32",
    "float64": "F64",
}
_CODE_DTYPES = {
    "BOOL": np.dtype("bool"),
    "U8": np.dtype("uint8"),
    "I8": np.dtype("int8"),
    "I16": np.dtype("int16"),
    "I32": np.dtype("int32"),
    "I64": np.dtype("int64"),
    "F16": np.dtype("float16"),
    "F32": np.dtype("float32"),
    "F64": np.dtype("float64"),
}


def _dtype_code(value: object) -> str:
    """Map a safetensors code or NumPy dtype to its file-format code."""
    if isinstance(value, str) and value.upper() in _FLOAT_CODES | set(_DTYPE_CODES.values()):
        return value.upper()
    name = getattr(value, "name", None)
    if name is not None and str(name) in _DTYPE_CODES:
        return _DTYPE_CODES[str(name)]
    try:
        dtype = np.dtype(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"unsupported safetensors dtype: {value!r}") from exc
    try:
        return _DTYPE_CODES[dtype.name]
    except KeyError as exc:
        raise ValueError(f"unsupported safetensors dtype: {dtype}") from exc


def _numpy_dtype_for_code(code: str, like: np.ndarray | None = None) -> np.dtype:
    if code == "BF16":
        if like is not None and like.dtype.name == "bfloat16":
            return like.dtype
        try:
            return np.dtype("bfloat16")
        except TypeError as exc:
            raise ValueError("BF16 output requires NumPy bfloat16 support") from exc
    try:
        return _CODE_DTYPES[code]
    except KeyError as exc:
        raise ValueError(f"unsupported safetensors dtype code: {code}") from exc


class TensorSource:
    """Read one safetensors file or all shards in a directory.

    ``read_rows`` only materializes the requested row range. ``load`` is for
    small adapter factors and intentionally returns a complete tensor.
    """

    def __init__(self, path: str | os.PathLike[str]):
        self.path = Path(path)
        if not self.path.exists():
            raise FileNotFoundError(self.path)
        if self.path.is_file():
            files = [self.path]
            self._root = self.path.parent
        elif self.path.is_dir():
            files = sorted(p for p in self.path.rglob("*.safetensors") if p.is_file())
            self._root = self.path
            if not files:
                raise ValueError(f"no .safetensors files found in {self.path}")
        else:
            raise ValueError(f"input must be a safetensors file or directory: {self.path}")

        self._stack = ExitStack()
        self._handles: dict[Path, object] = {}
        self._locations: dict[str, tuple[object, str]] = {}
        self._shapes: dict[str, tuple[int, ...]] = {}
        self._dtypes: dict[str, str] = {}
        try:
            for file_path in files:
                handle = self._stack.enter_context(
                    safe_open(str(file_path), framework="numpy", device="cpu")
                )
                self._handles[file_path] = handle
                for name in handle.keys():
                    if name in self._locations:
                        raise ValueError(f"duplicate tensor name across shards: {name}")
                    tensor_slice = handle.get_slice(name)
                    shape = tuple(int(dim) for dim in tensor_slice.get_shape())
                    code = str(tensor_slice.get_dtype()).upper()
                    self._locations[name] = (handle, name)
                    self._shapes[name] = shape
                    self._dtypes[name] = code
        except Exception:
            self.close()
            raise

    def __enter__(self) -> "TensorSource":
        return self

    def __exit__(self, exc_type: object, exc: object, traceback: object) -> None:
        self.close()

    def close(self) -> None:
        if self._stack is not None:
            self._stack.close()
            self._stack = None

    @property
    def names(self) -> list[str]:
        return sorted(self._locations)

    def shape(self, name: str) -> tuple[int, ...]:
        try:
            return self._shapes[name]
        except KeyError as exc:
            raise KeyError(f"tensor not found: {name}") from exc

    def dtype(self, name: str) -> str:
        try:
            return self._dtypes[name]
        except KeyError as exc:
            raise KeyError(f"tensor not found: {name}") from exc

    def validate_linear_weight(self, name: str) -> None:
        """Reject unsupported or quantized tensors for this linear-weight format."""
        shape = self.shape(name)
        if len(shape) != 2:
            raise ValueError(f"linear weight {name!r} must be 2-D, got shape {shape}")
        self._validate_floating(name)

    def _validate_floating(self, name: str) -> None:
        code = self.dtype(name)
        if code not in _FLOAT_CODES:
            raise ValueError(
                f"tensor {name!r} has unsupported/quantized dtype {code}; "
                "this NumPy format supports F16, F32, and F64 tensors"
            )

    def read_tensor_chunks(self, name: str, tile_rows: int) -> Iterable[np.ndarray]:
        """Yield floating tensor chunks along axis 0 (for passthrough tensors).

        This handles non-matrix floating weights without materializing an
        entire checkpoint tensor. Scalar tensors are yielded as one small
        value; named linear weights should use :meth:`read_rows` instead.
        """
        self._validate_floating(name)
        if tile_rows <= 0:
            raise ValueError("tile_rows must be positive")
        shape = self.shape(name)
        handle, key = self._locations[name]
        if not shape:
            yield np.asarray(handle.get_tensor(key))
            return
        for start in range(0, shape[0], tile_rows):
            stop = min(start + tile_rows, shape[0])
            yield np.asarray(handle.get_slice(key)[start:stop])

    def read_rows(self, name: str, start: int, stop: int) -> np.ndarray:
        """Return ``[start:stop, :]`` for a floating 2-D named linear weight."""
        self.validate_linear_weight(name)
        rows = self.shape(name)[0]
        if not (0 <= start <= stop <= rows):
            raise IndexError(f"invalid row range [{start}:{stop}] for {name!r} with {rows} rows")
        handle, key = self._locations[name]
        # PySafeSlice performs the requested data read rather than loading the
        # complete tensor, which is the key memory bound for base weights.
        tile = handle.get_slice(key)[start:stop, :]
        return np.asarray(tile)

    def load(self, name: str) -> np.ndarray:
        """Load a complete tensor, intended for low-rank adapter factors."""
        if name not in self._locations:
            raise KeyError(f"tensor not found: {name}")
        code = self.dtype(name)
        if code not in _FLOAT_CODES:
            raise ValueError(f"adapter tensor {name!r} must be floating point, got {code}")
        handle, key = self._locations[name]
        return np.asarray(handle.get_tensor(key))

    def source_digests(self) -> dict[str, str]:
        """Return SHA-256 digests keyed by paths relative to the input root."""
        result: dict[str, str] = {}
        for file_path in sorted(self._handles):
            try:
                label = file_path.relative_to(self._root).as_posix()
            except ValueError:
                label = file_path.name
            result[label] = sha256_file(file_path)
        return result


def sha256_file(path: str | os.PathLike[str], chunk_bytes: int = 1024 * 1024) -> str:
    """Hash a file without reading it all into memory."""
    if chunk_bytes <= 0:
        raise ValueError("chunk_bytes must be positive")
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        while True:
            chunk = stream.read(chunk_bytes)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def write_safetensors_stream(
    path: str | os.PathLike[str],
    tensors: Iterable[tuple[str, Sequence[int], object, Iterable[np.ndarray]]],
    *,
    metadata: Mapping[str, str] | None = None,
    staging_dir: str | os.PathLike[str] | None = None,
    copy_bytes: int = 4 * 1024 * 1024,
) -> None:
    """Write tensors as a deterministic safetensors file from row chunks.

    Each record is ``(name, shape, dtype, chunks)``. Chunks are contiguous
    slices along axis 0 whose concatenation must exactly match ``shape``.
    Tensor names must arrive in strictly increasing order. The complete output
    is staged beside the destination and published with an exclusive hard-link
    operation, so an existing destination is never replaced.
    """
    destination = Path(path)
    if destination.exists():
        raise FileExistsError(destination)
    if copy_bytes <= 0:
        raise ValueError("copy_bytes must be positive")
    parent = destination.parent
    if not parent.is_dir():
        raise FileNotFoundError(f"destination parent does not exist: {parent}")
    temp_dir = Path(staging_dir) if staging_dir is not None else parent
    if not temp_dir.is_dir():
        raise FileNotFoundError(f"staging directory does not exist: {temp_dir}")
    if temp_dir.stat().st_dev != parent.stat().st_dev:
        raise ValueError("staging_dir and destination must be on the same filesystem")

    if metadata is not None:
        if any(not isinstance(key, str) or not isinstance(value, str) for key, value in metadata.items()):
            raise ValueError("safetensors metadata keys and values must be strings")
        safe_metadata = dict(sorted(metadata.items()))
    else:
        safe_metadata = None

    payload = tempfile.TemporaryFile(mode="w+b", dir=temp_dir)
    published_temp: str | None = None
    header_entries: dict[str, dict[str, object]] = {}
    offset = 0
    previous_name: str | None = None
    try:
        for name, raw_shape, raw_dtype, chunks in tensors:
            if not isinstance(name, str) or not name or name == "__metadata__":
                raise ValueError(f"invalid tensor name: {name!r}")
            if previous_name is not None and name <= previous_name:
                raise ValueError("tensor records must be supplied in strictly increasing name order")
            previous_name = name
            shape = tuple(int(dim) for dim in raw_shape)
            if any(dim < 0 for dim in shape):
                raise ValueError(f"invalid tensor shape for {name!r}: {shape}")
            code = _dtype_code(raw_dtype)
            dtype = _numpy_dtype_for_code(code)
            expected_rows = shape[0] if shape else None
            seen_rows = 0
            scalar_seen = False
            tensor_bytes_start = offset
            for raw_chunk in chunks:
                chunk = np.asarray(raw_chunk)
                if not shape:
                    if scalar_seen or chunk.shape != ():
                        raise ValueError(f"scalar tensor {name!r} must receive exactly one scalar chunk")
                elif chunk.ndim != len(shape) or tuple(chunk.shape[1:]) != shape[1:]:
                    raise ValueError(
                        f"chunk shape {tuple(chunk.shape)} does not match tensor tail {shape[1:]} for {name!r}"
                    )
                if shape and chunk.shape[0] == 0:
                    raise ValueError(f"empty chunks are not allowed for {name!r}")
                if chunk.dtype.name != dtype.name:
                    raise ValueError(
                        f"chunk dtype {chunk.dtype} does not match requested {dtype} for {name!r}"
                    )
                if shape:
                    seen_rows += int(chunk.shape[0])
                    if seen_rows > expected_rows:
                        raise ValueError(f"too many rows supplied for tensor {name!r}")
                else:
                    scalar_seen = True
                # Safetensors payloads are little-endian. Convert at most the
                # current tile if the host/chunk uses another byte order.
                desired = dtype.newbyteorder("<") if dtype.itemsize > 1 else dtype
                if chunk.dtype != desired:
                    chunk = chunk.astype(desired, copy=False)
                if not chunk.flags.c_contiguous:
                    chunk = np.ascontiguousarray(chunk)
                view = memoryview(chunk).cast("B")
                payload.write(view)
                offset += view.nbytes
            if (shape and seen_rows != expected_rows) or (not shape and not scalar_seen):
                raise ValueError(
                    f"tensor {name!r} received {seen_rows} rows, expected {expected_rows}"
                )
            header_entries[name] = {
                "dtype": code,
                "shape": list(shape),
                "data_offsets": [tensor_bytes_start, offset],
            }

        if not header_entries:
            raise ValueError("cannot write an empty safetensors file")
        if safe_metadata is not None:
            header_entries["__metadata__"] = safe_metadata
        header = json.dumps(
            header_entries, ensure_ascii=False, separators=(",", ":")
        ).encode("utf-8")
        # The safetensors format permits trailing JSON whitespace; pad to an
        # 8-byte boundary, as the reference writers do.
        header += b" " * ((8 - len(header) % 8) % 8)

        with tempfile.NamedTemporaryFile(
            mode="w+b", dir=parent, prefix=f".{destination.name}.", suffix=".tmp", delete=False
        ) as final_file:
            published_temp = final_file.name
            final_file.write(struct.pack("<Q", len(header)))
            final_file.write(header)
            payload.seek(0)
            while True:
                data = payload.read(copy_bytes)
                if not data:
                    break
                final_file.write(data)
            final_file.flush()
            os.fsync(final_file.fileno())

        # link() is atomic and fails if another process already created path.
        os.link(published_temp, destination)
        os.unlink(published_temp)
        published_temp = None
        try:
            dir_fd = os.open(parent, os.O_RDONLY)
        except OSError:
            return
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
    finally:
        payload.close()
        if published_temp is not None:
            try:
                os.unlink(published_temp)
            except FileNotFoundError:
                pass
