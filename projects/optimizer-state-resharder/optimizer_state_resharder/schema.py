"""Versioned manifest types and validation for optimizer-state shards."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import PurePosixPath
from typing import Any, Mapping


FORMAT_VERSION = 1
DTYPE_BYTES = {
    "float16": 2,
    "bfloat16": 2,
    "float32": 4,
    "float64": 8,
}
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


@dataclass(frozen=True)
class Parameter:
    """A stable logical parameter identity and its optimizer metadata."""

    id: str
    shape: tuple[int, ...]
    dtype: str
    step: int

    @property
    def element_count(self) -> int:
        result = 1
        for dimension in self.shape:
            result *= dimension
        return result


@dataclass(frozen=True)
class Interval:
    """A parameter-local half-open element range and its byte locations."""

    parameter_id: str
    start: int
    end: int
    first_offset: int
    second_offset: int

    @property
    def elements(self) -> int:
        return self.end - self.start


@dataclass(frozen=True)
class RankShard:
    """The two flat moment files and their parameter-local intervals."""

    rank: int
    first_file: str
    second_file: str
    intervals: tuple[Interval, ...]
    first_sha256: str | None = None
    second_sha256: str | None = None


@dataclass(frozen=True)
class Manifest:
    version: int
    world_size: int
    parameters: tuple[Parameter, ...]
    shards: tuple[RankShard, ...]


def _safe_relative_path(value: Any, field: str) -> str:
    if not isinstance(value, str) or not value:
        raise ValueError(f"{field} must be a non-empty relative path")
    path = PurePosixPath(value)
    if (
        path.is_absolute()
        or ".." in path.parts
        or "\\" in value
        or "\x00" in value
        or re.match(r"^[A-Za-z]:", value)
        or path.as_posix() != value
    ):
        raise ValueError(f"{field} must be a safe relative POSIX path: {value!r}")
    return value


def _nonnegative_int(value: Any, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"{field} must be a non-negative integer")
    return value


def _sha256(value: Any, field: str) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str) or not _SHA256_RE.fullmatch(value):
        raise ValueError(f"{field} must be a lowercase 64-character SHA-256 digest or null")
    return value


def validate_manifest(manifest: Manifest) -> Manifest:
    """Validate logical coverage, rank layout, paths, and byte ranges.

    Moment files may contain gaps, which permits explicit alignment/padding, but
    no two declared intervals may address overlapping bytes in the same file.
    Every non-empty parameter must be covered exactly once across all ranks.
    """

    if isinstance(manifest.version, bool) or not isinstance(manifest.version, int):
        raise ValueError("manifest version must be an integer")
    if manifest.version != FORMAT_VERSION:
        raise ValueError(f"unsupported manifest version {manifest.version}; expected {FORMAT_VERSION}")
    if isinstance(manifest.world_size, bool) or not isinstance(manifest.world_size, int) or manifest.world_size < 1:
        raise ValueError("world_size must be a positive integer")

    parameters: dict[str, Parameter] = {}
    for parameter in manifest.parameters:
        if not isinstance(parameter.id, str) or not parameter.id:
            raise ValueError("parameter id must be a non-empty string")
        if parameter.id in parameters:
            raise ValueError(f"duplicate parameter id {parameter.id!r}")
        if not isinstance(parameter.dtype, str) or parameter.dtype not in DTYPE_BYTES:
            raise ValueError(f"unsupported dtype {parameter.dtype!r} for parameter {parameter.id!r}")
        if not isinstance(parameter.shape, tuple):
            raise ValueError(f"shape for parameter {parameter.id!r} must be a tuple")
        for dimension in parameter.shape:
            _nonnegative_int(dimension, f"shape dimension for {parameter.id}")
        _nonnegative_int(parameter.step, f"step for {parameter.id}")
        parameters[parameter.id] = parameter

    if len(manifest.shards) != manifest.world_size:
        raise ValueError("manifest must contain one shard descriptor for every rank, including empty ranks")
    shards_by_rank: dict[int, RankShard] = {}
    used_paths: dict[str, tuple[int, str]] = {}
    # (file, role) -> occupied byte ranges, with path treated as the actual file identity.
    occupied: dict[str, list[tuple[int, int, str]]] = {}
    coverage: dict[str, list[tuple[int, int, int]]] = {key: [] for key in parameters}

    for shard in manifest.shards:
        if isinstance(shard.rank, bool) or not isinstance(shard.rank, int) or not 0 <= shard.rank < manifest.world_size:
            raise ValueError(f"rank {shard.rank!r} is outside world_size {manifest.world_size}")
        if shard.rank in shards_by_rank:
            raise ValueError(f"duplicate rank descriptor {shard.rank}")
        first_file = _safe_relative_path(shard.first_file, f"rank {shard.rank} first_file")
        second_file = _safe_relative_path(shard.second_file, f"rank {shard.rank} second_file")
        for role, path in (("first", first_file), ("second", second_file)):
            prior = used_paths.get(path)
            if prior is not None:
                raise ValueError(f"moment file path {path!r} is reused by rank {shard.rank} ({role}) and {prior}")
            used_paths[path] = (shard.rank, role)
        _sha256(shard.first_sha256, f"rank {shard.rank} first_sha256")
        _sha256(shard.second_sha256, f"rank {shard.rank} second_sha256")

        for interval in shard.intervals:
            if not isinstance(interval.parameter_id, str) or interval.parameter_id not in parameters:
                raise ValueError(f"rank {shard.rank} refers to unknown parameter {interval.parameter_id!r}")
            parameter = parameters[interval.parameter_id]
            start = _nonnegative_int(interval.start, "interval start")
            end = _nonnegative_int(interval.end, "interval end")
            first_offset = _nonnegative_int(interval.first_offset, "first_offset")
            second_offset = _nonnegative_int(interval.second_offset, "second_offset")
            byte_width = DTYPE_BYTES[parameter.dtype]
            if first_offset % byte_width or second_offset % byte_width:
                raise ValueError(
                    f"moment offsets for parameter {parameter.id!r} must align to its {byte_width}-byte dtype"
                )
            if end <= start:
                raise ValueError("manifest intervals must be non-empty half-open ranges")
            if end > parameter.element_count:
                raise ValueError(f"interval for {parameter.id!r} ends past {parameter.element_count} elements")
            size = (end - start) * byte_width
            occupied.setdefault(first_file, []).append((first_offset, first_offset + size, parameter.id))
            occupied.setdefault(second_file, []).append((second_offset, second_offset + size, parameter.id))
            coverage[parameter.id].append((start, end, shard.rank))
        shards_by_rank[shard.rank] = shard

    missing_ranks = sorted(set(range(manifest.world_size)) - set(shards_by_rank))
    if missing_ranks:
        raise ValueError(f"missing rank descriptors: {missing_ranks}")

    for parameter_id, parameter in parameters.items():
        intervals = sorted(coverage[parameter_id])
        cursor = 0
        for start, end, rank in intervals:
            if start < cursor:
                raise ValueError(f"overlapping state for parameter {parameter_id!r} at rank {rank}, element {start}")
            if start > cursor:
                raise ValueError(f"missing state for parameter {parameter_id!r} in [{cursor}, {start})")
            cursor = end
        if cursor != parameter.element_count:
            if parameter.element_count == 0 and not intervals:
                continue
            raise ValueError(f"missing state for parameter {parameter_id!r} in [{cursor}, {parameter.element_count})")

    for path, ranges in occupied.items():
        previous_end = -1
        previous_parameter = ""
        for start, end, parameter_id in sorted(ranges):
            if start < previous_end:
                raise ValueError(f"overlapping byte ranges in {path!r}: {previous_parameter!r} and {parameter_id!r}")
            previous_end = end
            previous_parameter = parameter_id
    return manifest


def manifest_to_dict(manifest: Manifest) -> dict[str, Any]:
    """Return the canonical JSON-compatible representation of a manifest."""

    validate_manifest(manifest)
    return {
        "version": manifest.version,
        "world_size": manifest.world_size,
        "parameters": [
            {"id": p.id, "shape": list(p.shape), "dtype": p.dtype, "step": p.step}
            for p in manifest.parameters
        ],
        "shards": [
            {
                "rank": s.rank,
                "first_file": s.first_file,
                "second_file": s.second_file,
                "first_sha256": s.first_sha256,
                "second_sha256": s.second_sha256,
                "intervals": [
                    {
                        "parameter_id": i.parameter_id,
                        "start": i.start,
                        "end": i.end,
                        "first_offset": i.first_offset,
                        "second_offset": i.second_offset,
                    }
                    for i in s.intervals
                ],
            }
            for s in sorted(manifest.shards, key=lambda item: item.rank)
        ],
    }


def manifest_from_dict(document: Mapping[str, Any]) -> Manifest:
    """Parse and validate a JSON-compatible manifest object."""

    if not isinstance(document, Mapping):
        raise ValueError("manifest document must be an object")
    try:
        parameters = tuple(
            Parameter(
                id=item["id"],
                shape=tuple(item["shape"]),
                dtype=item["dtype"],
                step=item["step"],
            )
            for item in document["parameters"]
        )
        shards = tuple(
            RankShard(
                rank=item["rank"],
                first_file=item["first_file"],
                second_file=item["second_file"],
                intervals=tuple(
                    Interval(
                        parameter_id=interval["parameter_id"],
                        start=interval["start"],
                        end=interval["end"],
                        first_offset=interval["first_offset"],
                        second_offset=interval["second_offset"],
                    )
                    for interval in item["intervals"]
                ),
                first_sha256=item.get("first_sha256"),
                second_sha256=item.get("second_sha256"),
            )
            for item in document["shards"]
        )
        manifest = Manifest(
            version=document["version"],
            world_size=document["world_size"],
            parameters=parameters,
            shards=shards,
        )
    except (KeyError, TypeError) as error:
        raise ValueError(f"malformed manifest document: {error}") from error
    return validate_manifest(manifest)


def load_manifest(path: str) -> Manifest:
    """Load and validate a manifest from a UTF-8 JSON file."""

    with open(path, "r", encoding="utf-8") as source:
        try:
            document = json.load(source)
        except json.JSONDecodeError as error:
            raise ValueError(f"invalid JSON manifest {path!r}: {error}") from error
    return manifest_from_dict(document)


def dump_manifest(manifest: Manifest, path: str) -> None:
    """Write a deterministic, human-readable JSON manifest."""

    document = manifest_to_dict(manifest)
    with open(path, "w", encoding="utf-8", newline="\n") as destination:
        json.dump(document, destination, indent=2, sort_keys=True)
        destination.write("\n")
