"""Atomic materialization of a quiescent SQLite database/WAL pair."""

from __future__ import annotations

import errno
import json
import os
import tempfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from .parser import MAX_DATABASE_PAGES, SnapshotError, parse_snapshot


class SnapshotExportError(RuntimeError):
    """Raised when a safe standalone snapshot cannot be produced."""


@dataclass(frozen=True)
class ExportResult:
    page_size: int
    database_pages: int
    committed_frames: int
    incomplete_tail: bool
    output_path: str
    diagnostics: tuple[str, ...] = ()

    @property
    def size_bytes(self) -> int:
        return self.page_size * self.database_pages


def _signature(path: Path) -> tuple[Any, ...] | None:
    """Return both link and target metadata, including nanosecond timestamps."""
    try:
        link_stat = path.lstat()
    except FileNotFoundError:
        return None
    try:
        target_stat = path.stat()
    except FileNotFoundError:
        target_stat = None

    def fields(st: os.stat_result | None) -> tuple[Any, ...] | None:
        if st is None:
            return None
        return (
            st.st_dev,
            st.st_ino,
            st.st_mode,
            st.st_size,
            st.st_mtime_ns,
            st.st_ctime_ns,
        )

    return fields(link_stat), fields(target_stat)


def _capture_signature(db_path: Path, wal_path: Path, shm_path: Path) -> tuple[Any, ...]:
    return _signature(db_path), _signature(wal_path), _signature(shm_path)


def _active_shm_lock(shm_path: Path) -> bool:
    """Check SQLite's WAL-index lock bytes (120..127) without touching the file.

    On Linux, /proc/locks also sees locks owned by this process, unlike a
    lockf probe. This matters when an exporter is called from a process that
    itself has an open SQLite connection. The fallback takes and immediately
    releases a nonblocking advisory lock; it never creates or writes the SHM.
    """
    try:
        st = shm_path.stat()
    except FileNotFoundError:
        return False

    proc_locks = Path("/proc/locks")
    try:
        lines = proc_locks.read_text(encoding="ascii").splitlines()
    except (OSError, UnicodeError):
        lines = []
    else:
        wanted_dev = f"{os.major(st.st_dev):02x}:{os.minor(st.st_dev):02x}"
        for line in lines:
            fields = line.split()
            # Linux format: id: class advisory_type mode pid dev:ino start end
            if len(fields) < 8 or fields[1] not in {"POSIX", "OFDLCK"}:
                continue
            dev_inode = fields[5].split(":")
            if len(dev_inode) != 3 or f"{dev_inode[0]}:{dev_inode[1]}".lower() != wanted_dev.lower():
                continue
            try:
                inode = int(dev_inode[2])
                start = int(fields[6])
                end = int(fields[7]) if fields[7] != "EOF" else (1 << 63) - 1
            except ValueError:
                continue
            if inode == st.st_ino and start <= 127 and end >= 120:
                return True
        # A readable /proc/locks is authoritative, including locks in this PID.
        return False

    try:
        import fcntl
    except ImportError:
        # On platforms without a usable lock inspector we cannot assert that a
        # present WAL index is idle, so fail closed.
        raise SnapshotExportError(f"cannot inspect SQLite locks for {shm_path}")

    fd = -1
    try:
        fd = os.open(shm_path, os.O_RDWR | getattr(os, "O_CLOEXEC", 0))
        try:
            fcntl.lockf(fd, fcntl.LOCK_EX | fcntl.LOCK_NB, 8, 120, os.SEEK_SET)
        except OSError as exc:
            if exc.errno in (errno.EACCES, errno.EAGAIN):
                return True
            raise SnapshotExportError(f"cannot inspect SQLite locks for {shm_path}: {exc}") from exc
        else:
            fcntl.lockf(fd, fcntl.LOCK_UN, 8, 120, os.SEEK_SET)
            return False
    except OSError as exc:
        raise SnapshotExportError(f"cannot inspect SQLite locks for {shm_path}: {exc}") from exc
    finally:
        if fd >= 0:
            os.close(fd)


def _refuse_live_capture(shm_path: Path) -> None:
    if _active_shm_lock(shm_path):
        raise SnapshotExportError(
            f"source is live: SQLite WAL-index locks are held for {shm_path}"
        )


def _same_file(path_a: Path, path_b: Path) -> bool:
    try:
        return os.path.samefile(path_a, path_b)
    except (FileNotFoundError, OSError):
        return path_a.resolve(strict=False) == path_b.resolve(strict=False)


def _write_snapshot(db_path: Path, temporary_path: Path, snapshot: Any) -> None:
    page_size = snapshot.page_size
    page_count = snapshot.database_pages
    base_size = getattr(snapshot, "base_size", db_path.stat().st_size)
    if base_size < 0 or base_size % page_size:
        raise SnapshotExportError("base database size is not page aligned")
    base_pages = base_size // page_size
    overlay = snapshot.overlay
    block_pages = max(1, min(256, (16 * 1024 * 1024) // page_size))

    try:
        with db_path.open("rb", buffering=0) as source, temporary_path.open("wb", buffering=0) as target:
            for first_page in range(1, page_count + 1, block_pages):
                count = min(block_pages, page_count - first_page + 1)
                start_offset = (first_page - 1) * page_size
                block_length = count * page_size
                block = bytearray(block_length)

                # Copy the portion present in the base file. Pages beyond it
                # must be supplied by committed WAL frames.
                available = max(0, min(block_length, base_size - start_offset))
                if available:
                    source.seek(start_offset)
                    copied = 0
                    while copied < available:
                        piece = source.read(available - copied)
                        if not piece:
                            raise SnapshotExportError("database changed or ended while copying base pages")
                        block[copied : copied + len(piece)] = piece
                        copied += len(piece)

                for local_index in range(count):
                    page_number = first_page + local_index
                    page = overlay.get(page_number)
                    if page is not None:
                        if len(page) != page_size:
                            raise SnapshotExportError(
                                f"committed WAL overlay for page {page_number} has invalid length"
                            )
                        offset = local_index * page_size
                        block[offset : offset + page_size] = page
                    elif page_number > base_pages:
                        raise SnapshotExportError(
                            f"page {page_number} is absent from both base database and committed WAL"
                        )

                remaining = memoryview(block)
                while remaining:
                    written = target.write(remaining)
                    if not written:
                        raise SnapshotExportError("short write while assembling snapshot")
                    remaining = remaining[written:]
            target.flush()
            os.fsync(target.fileno())
            if os.fstat(target.fileno()).st_size != page_count * page_size:
                raise SnapshotExportError("assembled snapshot has unexpected size")
    except SnapshotExportError:
        raise
    except OSError as exc:
        raise SnapshotExportError(f"cannot assemble snapshot: {exc}") from exc


def export_snapshot(
    db_path: os.PathLike[str] | str,
    wal_path: os.PathLike[str] | str | None,
    output_path: os.PathLike[str] | str,
    *,
    max_pages: int = MAX_DATABASE_PAGES,
) -> ExportResult:
    """Write a standalone SQLite snapshot from a stable database/WAL pair.

    The source files are opened read-only. Output is assembled beside the
    destination, flushed, and atomically installed only after the source
    metadata and SQLite WAL-index locks are checked again.
    """
    database = Path(db_path).absolute()
    wal = Path(wal_path).absolute() if wal_path is not None else Path(f"{database}-wal")
    shm = Path(f"{database}-shm")
    output = Path(output_path).absolute()
    output_wal = Path(f"{output}-wal")
    output_shm = Path(f"{output}-shm")
    if not database.is_file():
        raise SnapshotExportError(f"database file does not exist: {database}")
    if any(_same_file(output, source) for source in (database, wal, shm)):
        raise SnapshotExportError("output path must be different from source database and WAL sidecars")
    if output_wal.exists() or output_shm.exists():
        raise SnapshotExportError(
            "output has existing SQLite WAL sidecars; refusing to install a main file that could be overlaid"
        )
    if not output.parent.is_dir():
        raise SnapshotExportError(f"output directory does not exist: {output.parent}")

    before = _capture_signature(database, wal, shm)
    _refuse_live_capture(shm)
    try:
        snapshot = parse_snapshot(database, wal, max_pages=max_pages)
    except SnapshotError:
        raise
    except Exception as exc:
        raise SnapshotExportError(f"cannot parse source snapshot: {exc}") from exc

    if _capture_signature(database, wal, shm) != before:
        raise SnapshotExportError("source database, WAL, or SHM changed during capture")
    _refuse_live_capture(shm)

    fd = -1
    temporary_path: Path | None = None
    try:
        fd, raw_path = tempfile.mkstemp(prefix=f".{output.name}.", suffix=".tmp", dir=output.parent)
        temporary_path = Path(raw_path)
        os.close(fd)
        fd = -1
        _write_snapshot(database, temporary_path, snapshot)

        if _capture_signature(database, wal, shm) != before:
            raise SnapshotExportError("source database, WAL, or SHM changed during export")
        _refuse_live_capture(shm)
        if output_wal.exists() or output_shm.exists():
            raise SnapshotExportError(
                "output acquired SQLite WAL sidecars during export; refusing to replace its main file"
            )

        os.replace(temporary_path, output)
        temporary_path = None
        try:
            dir_fd = os.open(output.parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
            try:
                os.fsync(dir_fd)
            finally:
                os.close(dir_fd)
        except OSError as exc:
            # The replacement is already atomic and complete. Report the
            # durability issue without deleting the valid exported database.
            raise SnapshotExportError(f"snapshot installed but output directory could not be synced: {exc}") from exc
    finally:
        if fd >= 0:
            os.close(fd)
        if temporary_path is not None:
            try:
                temporary_path.unlink()
            except FileNotFoundError:
                pass

    return ExportResult(
        page_size=snapshot.page_size,
        database_pages=snapshot.database_pages,
        committed_frames=snapshot.committed_frames,
        incomplete_tail=snapshot.incomplete_tail,
        output_path=str(output),
        diagnostics=tuple(snapshot.diagnostics),
    )


def result_as_json(result: ExportResult) -> str:
    return json.dumps(asdict(result), sort_keys=True)
