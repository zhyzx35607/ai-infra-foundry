"""Bounded, metadata-first access to wheel ZIP archives."""

from __future__ import annotations

import stat
import zipfile
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path, PurePosixPath


@dataclass(frozen=True)
class ArchiveLimits:
    """Hard limits applied before a member's contents are read."""

    max_archive_bytes: int = 100 * 1024 * 1024
    max_members: int = 10_000
    max_member_bytes: int = 32 * 1024 * 1024
    max_total_uncompressed_bytes: int = 512 * 1024 * 1024
    max_compression_ratio: float = 200.0

    def __post_init__(self) -> None:
        if (
            self.max_archive_bytes <= 0
            or self.max_members <= 0
            or self.max_member_bytes <= 0
            or self.max_total_uncompressed_bytes <= 0
            or self.max_compression_ratio <= 0
        ):
            raise ValueError("archive limits must be positive")


class ArchiveSafetyError(ValueError):
    """The archive violates a configured resource or structural bound."""


@dataclass(frozen=True)
class ArchiveMember:
    """A validated regular file from an archive."""

    name: str
    data: bytes


def _safe_member_name(name: str) -> bool:
    # ZIP names are conventionally POSIX paths, but reject Windows separators
    # and drive prefixes too so later extraction cannot reinterpret a name.
    normalized = name.replace("\\", "/")
    path = PurePosixPath(normalized)
    components = normalized.split("/")
    if name.endswith(("/", "\\")):
        components = components[:-1]
    return (
        bool(name)
        and not normalized.startswith("/")
        and not (len(normalized) >= 2 and normalized[1] == ":")
        and all(part not in {"", ".", ".."} for part in components)
        and not path.is_absolute()
    )


@contextmanager
def open_bounded_archive(
    path: str | Path, limits: ArchiveLimits | None = None
) -> Iterator[tuple[zipfile.ZipFile, list[zipfile.ZipInfo]]]:
    """Open a wheel after validating ZIP metadata, yielding its archive and members.

    No member payload is decompressed here. Callers should additionally cap
    individual reads (``ZipInfo.file_size``) before calling ``read``.
    """

    limits = limits or ArchiveLimits()
    archive_path = Path(path)
    try:
        archive_size = archive_path.stat().st_size
    except OSError as exc:
        raise ArchiveSafetyError(f"cannot stat archive: {exc}") from exc
    if archive_size > limits.max_archive_bytes:
        raise ArchiveSafetyError(
            f"archive is {archive_size} bytes; limit is {limits.max_archive_bytes}"
        )

    try:
        archive = zipfile.ZipFile(archive_path)
    except (OSError, zipfile.BadZipFile, RuntimeError) as exc:
        raise ArchiveSafetyError(f"invalid ZIP archive: {exc}") from exc

    try:
        members = archive.infolist()
        if len(members) > limits.max_members:
            raise ArchiveSafetyError(
                f"archive has {len(members)} members; limit is {limits.max_members}"
            )
        total_size = 0
        for member in members:
            if not _safe_member_name(member.filename):
                raise ArchiveSafetyError(f"unsafe member path: {member.filename!r}")
            if member.flag_bits & 0x1:
                raise ArchiveSafetyError(f"encrypted member is unsupported: {member.filename!r}")
            if member.file_size > limits.max_member_bytes:
                raise ArchiveSafetyError(
                    f"member {member.filename!r} is {member.file_size} bytes; "
                    f"limit is {limits.max_member_bytes}"
                )
            total_size += member.file_size
            if total_size > limits.max_total_uncompressed_bytes:
                raise ArchiveSafetyError("archive uncompressed size exceeds configured total limit")
            if member.file_size and member.compress_size == 0:
                raise ArchiveSafetyError(
                    f"member {member.filename!r} has impossible compressed size"
                )
            if (
                member.compress_size
                and member.file_size / member.compress_size > limits.max_compression_ratio
            ):
                raise ArchiveSafetyError(
                    f"member {member.filename!r} exceeds compression ratio limit"
                )
            mode = member.external_attr >> 16
            if stat.S_ISLNK(mode):
                raise ArchiveSafetyError(
                    f"symbolic link member is unsupported: {member.filename!r}"
                )
        yield archive, members
    finally:
        archive.close()


def read_member_bounded(archive: zipfile.ZipFile, member: zipfile.ZipInfo, max_bytes: int) -> bytes:
    """Read one member while enforcing a cap on actual decompressed bytes."""

    if max_bytes < 0:
        raise ValueError("max_bytes must be non-negative")
    if member.file_size > max_bytes:
        raise ArchiveSafetyError(
            f"member {member.filename!r} is {member.file_size} bytes; limit is {max_bytes}"
        )
    chunks: list[bytes] = []
    total = 0
    with archive.open(member) as stream:
        while True:
            chunk = stream.read(min(64 * 1024, max_bytes - total + 1))
            if not chunk:
                break
            total += len(chunk)
            if total > max_bytes:
                raise ArchiveSafetyError(
                    f"member {member.filename!r} expands beyond {max_bytes} bytes"
                )
            chunks.append(chunk)
    return b"".join(chunks)


def inspect_archive(path: str | Path, limits: ArchiveLimits | None = None) -> list[ArchiveMember]:
    """Return validated regular-file members after bounded decompression."""

    effective_limits = limits or ArchiveLimits()
    with open_bounded_archive(path, effective_limits) as (archive, infos):
        return [
            ArchiveMember(
                info.filename, read_member_bounded(archive, info, effective_limits.max_member_bytes)
            )
            for info in infos
            if not info.is_dir()
        ]
