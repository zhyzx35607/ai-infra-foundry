"""Bounded-buffer fixture generation, reshard execution, and comparison."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import struct
from pathlib import Path
from typing import Callable, Sequence

from .planner import plan_reshard
from .schema import (
    DTYPE_BYTES,
    FORMAT_VERSION,
    Interval,
    Manifest,
    Parameter,
    RankShard,
    load_manifest,
    manifest_to_dict,
    validate_manifest,
)


def _sha256_path(path: Path, buffer_bytes: int) -> str:
    digest = hashlib.sha256()
    with path.open("rb", buffering=0) as source:
        buffer = bytearray(max(1, buffer_bytes))
        view = memoryview(buffer)
        while True:
            count = source.readinto(view)
            if not count:
                break
            digest.update(view[:count])
    return digest.hexdigest()


def _within_root(root: Path, relative: str, *, require_file: bool = True) -> Path:
    candidate = root / relative
    resolved_root = root.resolve()
    resolved = candidate.resolve(strict=True)
    if not resolved.is_relative_to(resolved_root):
        raise ValueError(f"manifest path escapes its data directory: {relative!r}")
    if require_file and not resolved.is_file():
        raise ValueError(f"manifest path is not a regular file: {relative!r}")
    return resolved


def _parameter_pattern(parameter: Parameter, parameter_index: int, moment: int, seed: int) -> bytes:
    """Create a small deterministic little-endian pattern for fixture data."""
    digest = hashlib.sha256(parameter.id.encode("utf-8")).digest()
    identity = int.from_bytes(digest[:4], "little")
    width = DTYPE_BYTES[parameter.dtype]
    count = max(1, 8192 // width)
    result = bytearray()
    if parameter.dtype in ("float16", "bfloat16"):
        # Finite values near one, with low mantissa bits varying by identity,
        # moment, seed, and element index.
        mask = 0x03FF if parameter.dtype == "float16" else 0x007F
        base = 0x3C00 if parameter.dtype == "float16" else 0x3F80
        for index in range(count):
            bits = base | ((identity + parameter_index * 13 + moment * 67 + seed + index) & mask)
            result.extend(struct.pack("<H", bits))
    else:
        code = "<f" if parameter.dtype == "float32" else "<d"
        scale = 128.0
        for index in range(count):
            integer = (identity + parameter_index * 7919 + moment * 101 + seed * 17 + index * 31) % 65521
            value = (integer - 32760) / scale
            result.extend(struct.pack(code, value))
    return bytes(result)


def _write_pattern(destination, pattern: bytes, start: int, count: int, width: int) -> None:
    pattern_elements = len(pattern) // width
    chunk_elements = max(1, 1024 * 1024 // width)
    cursor = start
    remaining = count
    while remaining:
        amount = min(remaining, chunk_elements)
        first = cursor % pattern_elements
        contiguous = min(amount, pattern_elements - first)
        byte_start = first * width
        destination.write(pattern[byte_start : byte_start + contiguous * width])
        left = amount - contiguous
        if left:
            full_bytes = left * width
            repetitions, tail = divmod(full_bytes, len(pattern))
            block = pattern * repetitions + pattern[:tail]
            destination.write(block)
        cursor += amount
        remaining -= amount


def _balanced_ranges(total: int, world_size: int) -> tuple[tuple[int, int], ...]:
    quotient, remainder = divmod(total, world_size)
    ranges = []
    cursor = 0
    for rank in range(world_size):
        length = quotient + (rank < remainder)
        ranges.append((cursor, cursor + length))
        cursor += length
    return tuple(ranges)


def _align(offset: int, width: int) -> int:
    return (offset + width - 1) // width * width


def generate_fixture(
    root: str | os.PathLike[str],
    world_size: int,
    parameter_specs: Sequence[tuple[str, Sequence[int], str, int]],
    seed: int = 0,
) -> Manifest:
    """Generate deterministic flattened moment files and a checksummed manifest.

    Each rank owns a balanced contiguous interval of the stable parameter-id
    ordering. Generation uses a small repeated pattern and never holds a full
    tensor or checkpoint in memory.
    """
    if isinstance(world_size, bool) or not isinstance(world_size, int) or world_size < 1:
        raise ValueError("world_size must be a positive integer")
    if isinstance(seed, bool) or not isinstance(seed, int):
        raise ValueError("seed must be an integer")
    parameters = tuple(sorted(
        (Parameter(pid, tuple(shape), dtype, step) for pid, shape, dtype, step in parameter_specs),
        key=lambda parameter: parameter.id if isinstance(parameter.id, str) else "",
    ))
    if not parameters:
        raise ValueError("at least one parameter is required")
    seen_ids: set[str] = set()
    for parameter in parameters:
        if not isinstance(parameter.id, str) or not parameter.id or parameter.id in seen_ids:
            raise ValueError(f"parameter ids must be unique and non-empty: {parameter.id!r}")
        seen_ids.add(parameter.id)
        if not isinstance(parameter.dtype, str) or parameter.dtype not in DTYPE_BYTES:
            raise ValueError(f"unsupported dtype {parameter.dtype!r} for parameter {parameter.id!r}")
        if any(isinstance(dimension, bool) or not isinstance(dimension, int) or dimension < 0 for dimension in parameter.shape):
            raise ValueError(f"shape for parameter {parameter.id!r} must contain non-negative integers")
        if isinstance(parameter.step, bool) or not isinstance(parameter.step, int) or parameter.step < 0:
            raise ValueError(f"step for parameter {parameter.id!r} must be a non-negative integer")
    root_path = Path(root)
    root_path.mkdir(parents=True, exist_ok=True)
    if any(root_path.iterdir()):
        raise FileExistsError(f"fixture directory must be empty: {root_path}")
    total = sum(parameter.element_count for parameter in parameters)
    rank_ranges = _balanced_ranges(total, world_size)
    logical_starts: dict[str, int] = {}
    cursor = 0
    for parameter in parameters:
        logical_starts[parameter.id] = cursor
        cursor += parameter.element_count

    shards: list[RankShard] = []
    for rank, (rank_start, rank_end) in enumerate(rank_ranges):
        first_name = f"rank-{rank:05d}.first.bin"
        second_name = f"rank-{rank:05d}.second.bin"
        intervals: list[Interval] = []
        offset = 0
        with (root_path / first_name).open("wb") as first_file, (root_path / second_name).open("wb") as second_file:
            for parameter_index, parameter in enumerate(parameters):
                parameter_start = logical_starts[parameter.id]
                parameter_end = parameter_start + parameter.element_count
                start = max(rank_start, parameter_start)
                end = min(rank_end, parameter_end)
                if start >= end:
                    continue
                local_start = start - parameter_start
                local_end = end - parameter_start
                width = DTYPE_BYTES[parameter.dtype]
                offset = _align(offset, width)
                first_file.seek(offset)
                second_file.seek(offset)
                intervals.append(
                    Interval(parameter.id, local_start, local_end, offset, offset)
                )
                count = local_end - local_start
                _write_pattern(first_file, _parameter_pattern(parameter, parameter_index, 0, seed), local_start, count, width)
                _write_pattern(second_file, _parameter_pattern(parameter, parameter_index, 1, seed), local_start, count, width)
                offset += count * width
            first_file.flush()
            second_file.flush()
            os.fsync(first_file.fileno())
            os.fsync(second_file.fileno())
        first_hash = _sha256_path(root_path / first_name, 1024 * 1024)
        second_hash = _sha256_path(root_path / second_name, 1024 * 1024)
        shards.append(RankShard(rank, first_name, second_name, tuple(intervals), first_hash, second_hash))

    manifest = Manifest(FORMAT_VERSION, world_size, parameters, tuple(shards))
    validate_manifest(manifest)
    manifest_path = root_path / "manifest.json"
    with manifest_path.open("x", encoding="utf-8", newline="\n") as destination:
        json.dump(manifest_to_dict(manifest), destination, indent=2, sort_keys=True)
        destination.write("\n")
        destination.flush()
        os.fsync(destination.fileno())
    return manifest


def _check_source_checksums(manifest: Manifest, root: Path, buffer_bytes: int) -> None:
    for shard in manifest.shards:
        for role, relative, expected in (
            ("first", shard.first_file, shard.first_sha256),
            ("second", shard.second_file, shard.second_sha256),
        ):
            if expected is None:
                raise ValueError(f"source rank {shard.rank} is missing its {role} SHA-256 checksum")
            path = _within_root(root, relative)
            actual = _sha256_path(path, buffer_bytes)
            if actual != expected:
                raise ValueError(f"source checksum mismatch for rank {shard.rank} {role} file {relative!r}")


def _transfer_moment(
    *,
    source_path: Path,
    destination_path: Path,
    source_offset: int,
    destination_offset: int,
    byte_count: int,
    buffer: bytearray,
    on_bytes: Callable[[int], None],
) -> None:
    view = memoryview(buffer)
    with source_path.open("rb", buffering=0) as source, destination_path.open("r+b", buffering=0) as destination:
        source.seek(source_offset)
        destination.seek(destination_offset)
        remaining = byte_count
        while remaining:
            amount = min(remaining, len(buffer))
            read_count = source.readinto(view[:amount])
            if read_count != amount:
                raise ValueError(f"source file ended early at byte offset {source.tell()}")
            destination.write(view[:amount])
            remaining -= amount
            on_bytes(amount)


def execute_reshard(
    source_manifest_path: str | os.PathLike[str],
    output_dir: str | os.PathLike[str],
    target_world_size: int,
    buffer_bytes: int = 4 * 1024 * 1024,
    interrupt_after_bytes: int | None = None,
) -> Manifest:
    """Reshard into a hidden staging directory, then atomically publish it.

    A failed or interrupted execution never publishes a manifest or output
    directory. Any stale staging directory is removed before a restart.
    """
    if isinstance(buffer_bytes, bool) or not isinstance(buffer_bytes, int) or buffer_bytes < 1:
        raise ValueError("buffer_bytes must be a positive integer")
    if interrupt_after_bytes is not None and interrupt_after_bytes < 1:
        raise ValueError("interrupt_after_bytes must be positive when specified")

    source_manifest_path = Path(source_manifest_path).resolve(strict=True)
    source_manifest = load_manifest(source_manifest_path)
    source_root = source_manifest_path.parent
    plan = plan_reshard(source_manifest, target_world_size)
    output_path = Path(output_dir).absolute()
    output_path.parent.mkdir(parents=True, exist_ok=True)
    staging = output_path.with_name(f".{output_path.name}.staging")
    if output_path.exists() or output_path.is_symlink():
        raise FileExistsError(f"destination already exists: {output_path}")
    if staging.is_symlink():
        raise ValueError(f"refusing to replace symlink staging directory: {staging}")
    if staging.exists():
        if not staging.is_dir():
            raise ValueError(f"staging path is not a directory: {staging}")
        shutil.rmtree(staging)
    staging.mkdir()

    # Reject incomplete or altered input before staging any destination bytes.
    _check_source_checksums(source_manifest, source_root, min(buffer_bytes, 1024 * 1024))

    target_by_rank = {shard.rank: shard for shard in plan.shards}
    for shard in plan.shards:
        (staging / shard.first_file).touch()
        (staging / shard.second_file).touch()

    transfer_buffer = bytearray(buffer_bytes)
    copied = 0

    def count_bytes(amount: int) -> None:
        nonlocal copied
        copied += amount
        if interrupt_after_bytes is not None and copied >= interrupt_after_bytes:
            raise InterruptedError(f"simulated interruption after {copied} bytes")

    parameter_by_id = {parameter.id: parameter for parameter in source_manifest.parameters}
    for transfer in plan.transfers:
        width = DTYPE_BYTES[parameter_by_id[transfer.parameter_id].dtype]
        # Keep chunk boundaries element-aligned, including when a caller asks
        # for a buffer smaller than one element.
        chunk_capacity = max(width, (buffer_bytes // width) * width)
        if len(transfer_buffer) != chunk_capacity:
            transfer_buffer = bytearray(chunk_capacity)
        byte_count = transfer.elements * width
        target = target_by_rank[transfer.target_rank]
        for source_relative, target_relative, source_offset, target_offset in (
            (transfer.source_first_file, target.first_file, transfer.source_first_offset, transfer.target_first_offset),
            (transfer.source_second_file, target.second_file, transfer.source_second_offset, transfer.target_second_offset),
        ):
            source_path = _within_root(source_root, source_relative)
            destination_path = staging / target_relative
            _transfer_moment(
                source_path=source_path,
                destination_path=destination_path,
                source_offset=source_offset,
                destination_offset=target_offset,
                byte_count=byte_count,
                buffer=transfer_buffer,
                on_bytes=count_bytes,
            )

    # Detect a source mutation racing with the copy. Hashes are measured again
    # after all reads, and target files are flushed before their checksums.
    _check_source_checksums(source_manifest, source_root, min(buffer_bytes, 1024 * 1024))

    output_shards: list[RankShard] = []
    for shard in plan.shards:
        first_path = staging / shard.first_file
        second_path = staging / shard.second_file
        for path in (first_path, second_path):
            with path.open("r+b") as destination:
                destination.flush()
                os.fsync(destination.fileno())
        output_shards.append(
            RankShard(
                rank=shard.rank,
                first_file=shard.first_file,
                second_file=shard.second_file,
                intervals=shard.intervals,
                first_sha256=_sha256_path(first_path, min(buffer_bytes, 1024 * 1024)),
                second_sha256=_sha256_path(second_path, min(buffer_bytes, 1024 * 1024)),
            )
        )

    output_manifest = Manifest(
        FORMAT_VERSION,
        plan.target_world_size,
        source_manifest.parameters,
        tuple(output_shards),
    )
    validate_manifest(output_manifest)
    manifest_path = staging / "manifest.json"
    with manifest_path.open("x", encoding="utf-8", newline="\n") as destination:
        json.dump(manifest_to_dict(output_manifest), destination, indent=2, sort_keys=True)
        destination.write("\n")
        destination.flush()
        os.fsync(destination.fileno())
    directory_fd = os.open(staging, os.O_RDONLY)
    try:
        os.fsync(directory_fd)
    finally:
        os.close(directory_fd)
    if output_path.exists():
        raise FileExistsError(f"destination appeared during reshard: {output_path}")
    staging.rename(output_path)
    parent_fd = os.open(output_path.parent, os.O_RDONLY)
    try:
        os.fsync(parent_fd)
    finally:
        os.close(parent_fd)
    return output_manifest


def _intervals_for(manifest: Manifest, parameter_id: str, moment: int):
    for shard in manifest.shards:
        for interval in shard.intervals:
            if interval.parameter_id == parameter_id:
                offset = interval.first_offset if moment == 0 else interval.second_offset
                relative = shard.first_file if moment == 0 else shard.second_file
                yield interval, relative, offset


def _read_exact_at(path: Path, offset: int, size: int) -> bytes:
    with path.open("rb", buffering=0) as source:
        source.seek(offset)
        result = bytearray(size)
        view = memoryview(result)
        cursor = 0
        while cursor < size:
            count = source.readinto(view[cursor:])
            if not count:
                raise ValueError(f"file ended early while reading {path} at offset {offset + cursor}")
            cursor += count
        return bytes(result)


def compare_logical_state(
    manifest_a_path: str | os.PathLike[str],
    root_a: str | os.PathLike[str],
    manifest_b_path: str | os.PathLike[str],
    root_b: str | os.PathLike[str],
    buffer_bytes: int = 1024 * 1024,
) -> None:
    """Compare both flattened moments and parameter metadata without full loads."""
    if buffer_bytes < 1:
        raise ValueError("buffer_bytes must be positive")
    manifest_a = load_manifest(manifest_a_path)
    manifest_b = load_manifest(manifest_b_path)
    params_a = {parameter.id: parameter for parameter in manifest_a.parameters}
    params_b = {parameter.id: parameter for parameter in manifest_b.parameters}
    if params_a != params_b:
        raise ValueError("logical parameter identities, shapes, dtypes, or steps differ")
    root_a_path = Path(root_a)
    root_b_path = Path(root_b)
    _check_source_checksums(manifest_a, root_a_path, min(buffer_bytes, 1024 * 1024))
    _check_source_checksums(manifest_b, root_b_path, min(buffer_bytes, 1024 * 1024))

    for parameter_id in sorted(params_a):
        parameter = params_a[parameter_id]
        width = DTYPE_BYTES[parameter.dtype]
        max_elements = max(1, buffer_bytes // width)
        for moment in (0, 1):
            left = list(_intervals_for(manifest_a, parameter_id, moment))
            right = list(_intervals_for(manifest_b, parameter_id, moment))
            left.sort(key=lambda item: item[0].start)
            right.sort(key=lambda item: item[0].start)
            li = ri = 0
            position = 0
            loffset = roffset = 0
            while position < parameter.element_count:
                if li >= len(left) or ri >= len(right):
                    raise ValueError(f"missing logical state while comparing {parameter_id!r}")
                linterval, lfile, lbase = left[li]
                rinterval, rfile, rbase = right[ri]
                lpos = linterval.start + loffset
                rpos = rinterval.start + roffset
                if lpos != position or rpos != position:
                    raise ValueError(f"misaligned logical state while comparing {parameter_id!r} at element {position}")
                count = min(
                    max_elements,
                    linterval.end - lpos,
                    rinterval.end - rpos,
                )
                left_path = _within_root(root_a_path, lfile)
                right_path = _within_root(root_b_path, rfile)
                left_bytes = _read_exact_at(left_path, lbase + loffset * width, count * width)
                right_bytes = _read_exact_at(right_path, rbase + roffset * width, count * width)
                if left_bytes != right_bytes:
                    raise ValueError(f"moment {moment + 1} differs for {parameter_id!r} at element {position}")
                position += count
                loffset += count
                roffset += count
                if linterval.start + loffset == linterval.end:
                    li += 1
                    loffset = 0
                if rinterval.start + roffset == rinterval.end:
                    ri += 1
                    roffset = 0
