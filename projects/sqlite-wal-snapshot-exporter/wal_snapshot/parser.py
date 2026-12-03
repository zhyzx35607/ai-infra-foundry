"""Read-only parser for a stable SQLite database and its WAL file."""

from __future__ import annotations

import os
import struct
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

from .format import (
    DATABASE_MAGIC,
    WAL_FRAME_HEADER_SIZE,
    WAL_HEADER_SIZE,
    WAL_MAGIC_BIG_CHECKSUM,
    WAL_MAGIC_LITTLE_CHECKSUM,
    WAL_VERSION,
    FormatError,
    checksum_words,
    parse_page_size,
    split_checksum,
)

MAX_DATABASE_PAGES = 1_000_000
MAX_WAL_FRAMES = 100_000
MAX_OVERLAY_BYTES = 256 * 1024 * 1024


class SnapshotError(ValueError):
    """The capture cannot safely be represented as a standalone snapshot."""


class SourceChangedError(SnapshotError):
    """A source file changed while it was being parsed."""


class WalCorruptionError(SnapshotError):
    """Corruption intersects WAL history containing a commit marker."""


@dataclass(frozen=True)
class Snapshot:
    """Committed page overlay and source geometry for one database capture."""

    page_size: int
    database_pages: int
    overlay: dict[int, bytes]
    committed_frames: int
    incomplete_tail: bool
    diagnostics: tuple[str, ...]
    base_pages: int
    base_size: int

    @property
    def database_size(self) -> int:
        return self.database_pages * self.page_size


def _stamp(path: Path) -> tuple[int, int, int, int]:
    stat = path.stat()
    return stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns


def _read_database_header(db_path: Path, max_pages: int) -> tuple[int, int, int]:
    try:
        size = db_path.stat().st_size
        with db_path.open("rb") as db:
            header = db.read(100)
    except OSError as exc:
        raise SnapshotError(f"cannot read database file: {exc}") from exc
    if len(header) < 100 or header[:16] != DATABASE_MAGIC:
        raise FormatError("database file has no valid 100-byte SQLite header")
    page_size = parse_page_size(struct.unpack_from(">H", header, 16)[0])
    reserved = header[20]
    if reserved > page_size - 480:
        raise FormatError("database reserved-byte count leaves an invalid usable page size")
    if size < page_size or size % page_size:
        raise FormatError("database file length is not a positive whole number of pages")
    base_pages = size // page_size
    if base_pages > max_pages:
        raise SnapshotError(f"database exceeds configured page limit ({max_pages})")
    # The in-header page count is valid only when the two version counters match.
    change_counter = struct.unpack_from(">I", header, 24)[0]
    version_valid_for = struct.unpack_from(">I", header, 92)[0]
    header_pages = struct.unpack_from(">I", header, 28)[0]
    if change_counter == version_valid_for and header_pages and header_pages != base_pages:
        raise FormatError("database header page count disagrees with the file length")
    return page_size, base_pages, size


def _later_commit_marker(
    wal: BinaryIO,
    start: int,
    complete_frames: int,
    frame_size: int,
    salts: tuple[int, int],
) -> bool:
    """Find a structurally intact commit marker after an invalid frame."""
    for frame_index in range(start, complete_frames):
        wal.seek(WAL_HEADER_SIZE + frame_index * frame_size)
        header = wal.read(WAL_FRAME_HEADER_SIZE)
        if len(header) != WAL_FRAME_HEADER_SIZE:
            return False
        _page_number, database_pages, salt1, salt2 = struct.unpack_from(">IIII", header)
        if (salt1, salt2) == salts and database_pages > 0:
            return True
    return False


def _same_stamp(path: Path, expected: tuple[int, int, int, int]) -> bool:
    try:
        return _stamp(path) == expected
    except OSError:
        return False


def parse_snapshot(
    db_path: str | os.PathLike[str],
    wal_path: str | os.PathLike[str] | None = None,
    *,
    max_pages: int = MAX_DATABASE_PAGES,
    max_frames: int = MAX_WAL_FRAMES,
    max_overlay_bytes: int = MAX_OVERLAY_BYTES,
) -> Snapshot:
    """Parse a database and optional WAL into the last committed page overlay.

    Only complete, checksum-valid frames through a commit marker are included.
    Partial frames and complete frames after the last commit are reported but
    excluded. A damaged frame followed by a structurally intact commit marker
    is rejected because committed history can no longer be proven sound.
    """
    if max_pages < 1 or max_frames < 1 or max_overlay_bytes < 1:
        raise ValueError("page, frame, and overlay limits must be positive")
    database = Path(db_path)
    wal_file = Path(wal_path) if wal_path is not None else Path(f"{database}-wal")
    try:
        db_before = _stamp(database)
    except OSError as exc:
        raise SnapshotError(f"cannot stat database file: {exc}") from exc
    page_size, base_pages, base_size = _read_database_header(database, max_pages)
    diagnostics: list[str] = []
    committed_overlay: dict[int, bytes] = {}
    committed_frames = 0
    database_pages = base_pages
    incomplete_tail = False

    try:
        wal_before = _stamp(wal_file)
    except FileNotFoundError:
        wal_before = None
    except OSError as exc:
        raise SnapshotError(f"cannot stat WAL file: {exc}") from exc

    if wal_before is not None and wal_before[2] > 0:
        with wal_file.open("rb") as wal:
            wal_header = wal.read(WAL_HEADER_SIZE)
            if len(wal_header) < WAL_HEADER_SIZE:
                incomplete_tail = True
                diagnostics.append(f"ignored incomplete WAL header ({len(wal_header)} of {WAL_HEADER_SIZE} bytes)")
                wal_header = b""
            if not wal_header:
                # The base database is independently page-aligned and readable;
                # a partial first WAL header cannot establish any committed frames.
                pass
            else:
                magic, version, wal_page_size = struct.unpack_from(">III", wal_header, 0)
                if magic not in (WAL_MAGIC_LITTLE_CHECKSUM, WAL_MAGIC_BIG_CHECKSUM):
                    raise FormatError(f"unsupported WAL magic: 0x{magic:08x}")
                if version != WAL_VERSION:
                    raise FormatError(f"unsupported WAL format version: {version}")
                if parse_page_size(wal_page_size) != page_size:
                    raise FormatError("WAL page size disagrees with database page size")
                checksum_order = "little" if magic == WAL_MAGIC_LITTLE_CHECKSUM else "big"
                stored_header_checksum = split_checksum(wal_header[24:32])
                computed_header_checksum = checksum_words(wal_header[:24], (0, 0), checksum_order)
                if stored_header_checksum != computed_header_checksum:
                    raise WalCorruptionError("WAL header checksum mismatch")
                salts = struct.unpack_from(">II", wal_header, 16)
                frame_size = WAL_FRAME_HEADER_SIZE + page_size
                payload_length = wal_before[2] - WAL_HEADER_SIZE
                complete_frames, trailing_bytes = divmod(payload_length, frame_size)
                if complete_frames > max_frames:
                    raise SnapshotError(f"WAL exceeds configured frame limit ({max_frames})")
                incomplete_tail = trailing_bytes != 0
                if incomplete_tail:
                    diagnostics.append(f"ignored incomplete trailing WAL frame data ({trailing_bytes} bytes)")

                rolling = stored_header_checksum
                pending: dict[int, bytes] = {}
                pending_exceeded_limit = False
                valid_frame_count = 0
                invalid_tail_at: int | None = None
                for index in range(complete_frames):
                    offset = WAL_HEADER_SIZE + index * frame_size
                    wal.seek(offset)
                    frame_header = wal.read(WAL_FRAME_HEADER_SIZE)
                    page_data = wal.read(page_size)
                    if len(frame_header) != WAL_FRAME_HEADER_SIZE or len(page_data) != page_size:
                        # The original size was already sampled; this means capture raced.
                        raise SourceChangedError("WAL file shortened while parsing")
                    page_number, commit_pages, salt1, salt2, check1, check2 = struct.unpack(">IIIIII", frame_header)
                    structurally_valid = (
                        (salt1, salt2) == salts
                        and 0 < page_number <= max_pages
                        and (commit_pages == 0 or 0 < commit_pages <= max_pages)
                    )
                    next_rolling = rolling
                    if structurally_valid:
                        next_rolling = checksum_words(frame_header[:8] + page_data, rolling, checksum_order)
                        structurally_valid = (check1, check2) == next_rolling
                    if not structurally_valid:
                        current_commit_marker = commit_pages > 0
                        future_commit = current_commit_marker or _later_commit_marker(
                            wal, index, complete_frames, frame_size, salts
                        )
                        if future_commit:
                            raise WalCorruptionError(f"invalid WAL frame {index + 1} precedes committed history")
                        invalid_tail_at = index
                        diagnostics.append(f"ignored invalid uncommitted WAL tail beginning at frame {index + 1}")
                        break
                    rolling = next_rolling
                    valid_frame_count += 1
                    if page_number not in pending and not pending_exceeded_limit:
                        if (len(pending) + len(committed_overlay) + 1) * page_size > max_overlay_bytes:
                            pending.clear()
                            pending_exceeded_limit = True
                            diagnostics.append("ignored oversized uncommitted WAL transaction data")
                        else:
                            pending[page_number] = page_data
                    elif not pending_exceeded_limit:
                        pending[page_number] = page_data
                    if commit_pages:
                        if pending_exceeded_limit:
                            raise SnapshotError(
                                f"committed page overlay exceeds configured byte limit ({max_overlay_bytes})"
                            )
                        committed_overlay.update(
                            (number, data) for number, data in pending.items() if number <= commit_pages
                        )
                        for number in tuple(committed_overlay):
                            if number > commit_pages:
                                del committed_overlay[number]
                        pending.clear()
                        pending_exceeded_limit = False
                        committed_frames = index + 1
                        database_pages = commit_pages

                if invalid_tail_at is None and valid_frame_count > committed_frames:
                    dangling = valid_frame_count - committed_frames
                    diagnostics.append(f"ignored {dangling} complete uncommitted WAL frame(s)")

    if not _same_stamp(database, db_before):
        raise SourceChangedError("database file changed while parsing")
    if wal_before is not None:
        if not _same_stamp(wal_file, wal_before):
            raise SourceChangedError("WAL file changed while parsing")
    else:
        try:
            wal_file.stat()
        except FileNotFoundError:
            pass
        except OSError as exc:
            raise SnapshotError(f"cannot restat WAL file: {exc}") from exc
        else:
            raise SourceChangedError("WAL file appeared while parsing")

    # A committed WAL may enlarge the database. Every newly allocated page must
    # have appeared in a committed frame; otherwise the capture is inconsistent.
    if database_pages > base_pages:
        missing = next((p for p in range(base_pages + 1, database_pages + 1) if p not in committed_overlay), None)
        if missing is not None:
            raise SnapshotError(f"committed database extent has no page image for page {missing}")
    return Snapshot(
        page_size=page_size,
        database_pages=database_pages,
        overlay=committed_overlay,
        committed_frames=committed_frames,
        incomplete_tail=incomplete_tail,
        diagnostics=tuple(diagnostics),
        base_pages=base_pages,
        base_size=base_size,
    )
