"""Behavioral verification using real SQLite WAL files.

The fixtures deliberately keep the writer open while copying its database and
WAL files.  SQLite spills pages from the final open transaction into the WAL,
but those frames have no commit marker and therefore must not appear in an
exported snapshot.
"""

from __future__ import annotations

import argparse
import json
import random
import shutil
import sqlite3
import struct
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

from .export import ExportResult, export_snapshot


_PACKAGE_DIR = Path(__file__).resolve().parent
_PROJECT_DIR = _PACKAGE_DIR.parent
_WAL_HEADER_SIZE = 32
_WAL_FRAME_HEADER_SIZE = 24


@dataclass
class Fixture:
    db_path: Path
    wal_path: Path
    committed_rows: list[tuple[int, str]]
    commit_ends: list[tuple[int, list[tuple[int, str]]]]
    page_size: int
    committed_wal_size: int
    wal_size_with_uncommitted: int


def _wal_size(path: Path) -> int:
    return path.stat().st_size if path.exists() else 0


def _copy_capture(db: Path, wal: Path, capture_dir: Path) -> tuple[Path, Path]:
    capture_dir.mkdir(parents=True, exist_ok=True)
    captured_db = capture_dir / "capture.sqlite"
    captured_wal = capture_dir / "capture.sqlite-wal"
    # The connection is idle during these two copies and no checkpoint can run
    # because automatic checkpoints are disabled.  The capture intentionally
    # omits the live connection's -shm lock table.
    shutil.copyfile(db, captured_db)
    shutil.copyfile(wal, captured_wal)
    return captured_db, captured_wal


def _make_fixture(directory: Path, seed: int, page_size: int) -> Fixture:
    directory.mkdir(parents=True, exist_ok=True)
    source_db = directory / "source.sqlite"
    source_wal = Path(f"{source_db}-wal")
    connection = sqlite3.connect(source_db)
    try:
        connection.execute(f"PRAGMA page_size={page_size}")
        # Put the empty schema in the base database so even a capture whose WAL
        # contains no committed frames is a queryable standalone snapshot.
        connection.execute(
            "CREATE TABLE records (id INTEGER PRIMARY KEY, value TEXT NOT NULL)"
        )
        connection.commit()
        mode = connection.execute("PRAGMA journal_mode=WAL").fetchone()[0]
        if str(mode).lower() != "wal":
            raise RuntimeError(f"SQLite refused WAL mode (got {mode!r})")
        connection.execute("PRAGMA wal_autocheckpoint=0")
        connection.execute("PRAGMA cache_size=2")
        connection.execute("PRAGMA cache_spill=ON")

        rng = random.Random(seed ^ (page_size << 8))
        rows: list[tuple[int, str]] = []
        commit_ends: list[tuple[int, list[tuple[int, str]]]] = []
        next_id = 1
        for transaction in range(2):
            batch: list[tuple[int, str]] = []
            for item in range(12):
                value = f"committed-{transaction}-{item}-{rng.getrandbits(64):016x}"
                batch.append((next_id, value))
                next_id += 1
            connection.executemany(
                "INSERT INTO records(id, value) VALUES (?, ?)", batch
            )
            connection.commit()
            rows.extend(batch)
            commit_ends.append((_wal_size(source_wal), list(rows)))

        committed_wal_size = _wal_size(source_wal)
        if committed_wal_size <= _WAL_HEADER_SIZE:
            raise RuntimeError("SQLite did not retain a committed WAL")

        # Exceed the tiny page cache to force SQLite to spill pages from this
        # still-open transaction to WAL before commit. These rows are never
        # committed and must not be visible in the exported snapshot.
        if page_size == 512:
            uncommitted_count, payload_size = 96, 360
        elif page_size == 4096:
            uncommitted_count, payload_size = 120, 1200
        else:
            uncommitted_count, payload_size = 420, 1100
        connection.execute("BEGIN IMMEDIATE")
        payload = "u" * payload_size
        for item in range(uncommitted_count):
            connection.execute(
                "INSERT INTO records(id, value) VALUES (?, ?)",
                (next_id + item, f"uncommitted-{item}-{payload}"),
            )
        wal_size_with_uncommitted = _wal_size(source_wal)
        if wal_size_with_uncommitted <= committed_wal_size:
            raise RuntimeError(
                "SQLite did not spill the open transaction into WAL; "
                "cannot verify uncommitted-tail handling"
            )

        capture_dir = directory / "capture"
        captured_db, captured_wal = _copy_capture(
            source_db, source_wal, capture_dir
        )
        return Fixture(
            db_path=captured_db,
            wal_path=captured_wal,
            committed_rows=rows,
            commit_ends=commit_ends,
            page_size=page_size,
            committed_wal_size=committed_wal_size,
            wal_size_with_uncommitted=wal_size_with_uncommitted,
        )
    finally:
        if connection.in_transaction:
            connection.rollback()
        connection.close()


def _query_rows(db_path: Path) -> list[tuple[int, str]]:
    with sqlite3.connect(db_path) as connection:
        return list(
            connection.execute("SELECT id, value FROM records ORDER BY id")
        )


def _assert_integrity(db_path: Path) -> None:
    with sqlite3.connect(db_path) as connection:
        result = connection.execute("PRAGMA integrity_check").fetchone()
    if result != ("ok",):
        raise AssertionError(f"PRAGMA integrity_check for {db_path}: {result!r}")


def _export_and_check(
    fixture: Fixture,
    output_path: Path,
    expected_rows: list[tuple[int, str]],
) -> ExportResult:
    result = export_snapshot(fixture.db_path, fixture.wal_path, output_path)
    _assert_integrity(output_path)
    actual = _query_rows(output_path)
    if actual != expected_rows:
        raise AssertionError(
            f"exported rows differ: expected {len(expected_rows)} rows, "
            f"got {len(actual)}"
        )
    return result


def _read_wal_layout(wal_path: Path) -> tuple[bytes, int, list[tuple[int, int]]]:
    data = wal_path.read_bytes()
    if len(data) < _WAL_HEADER_SIZE:
        raise AssertionError("fixture WAL header is incomplete")
    page_size = struct.unpack_from(">I", data, 8)[0]
    if page_size == 1:
        page_size = 65536
    frame_size = _WAL_FRAME_HEADER_SIZE + page_size
    if (len(data) - _WAL_HEADER_SIZE) % frame_size:
        raise AssertionError("SQLite fixture WAL does not end on a whole frame")
    frames: list[tuple[int, int]] = []
    offset = _WAL_HEADER_SIZE
    while offset < len(data):
        database_pages = struct.unpack_from(">I", data, offset + 4)[0]
        frames.append((offset, database_pages))
        offset += frame_size
    return data, page_size, frames


def _accepted_export(
    fixture: Fixture, output_path: Path, expected_rows: list[tuple[int, str]]
) -> ExportResult | None:
    """Export and validate a WAL prefix that has a known baseline snapshot."""
    try:
        result = export_snapshot(fixture.db_path, fixture.wal_path, output_path)
    except Exception:
        if output_path.exists():
            raise AssertionError("a rejected export left a visible output file")
        return None
    _assert_integrity(output_path)
    actual = _query_rows(output_path)
    if actual != expected_rows:
        raise AssertionError(
            f"exported rows differ: expected {len(expected_rows)} rows, "
            f"got {len(actual)}"
        )
    return result


def _run_truncate_matrix(directory: Path, seed: int) -> dict[str, int]:
    fixture = _make_fixture(directory / "truncate", seed, 4096)
    wal_bytes, page_size, frames = _read_wal_layout(fixture.wal_path)
    stride = _WAL_FRAME_HEADER_SIZE + page_size
    commit_states: list[tuple[int, list[tuple[int, str]]]] = fixture.commit_ends
    commit_offsets = [end for end, _ in commit_states]

    # Try every whole-frame prefix, so each SQLite commit boundary and the
    # uncommitted frames after it are exercised. Then add cuts inside frame
    # headers and payloads to prove a short trailing frame is ignored.
    cutoffs = {_WAL_HEADER_SIZE + n * stride for n in range(len(frames) + 1)}
    cutoffs.update((0, 1, _WAL_HEADER_SIZE - 1))
    for commit_end in commit_offsets:
        for delta in (-1, 1):
            if 0 <= commit_end + delta <= len(wal_bytes):
                cutoffs.add(commit_end + delta)
    last_commit_frame = max(
        i for i, (_, db_pages) in enumerate(frames) if db_pages > 0
    )
    tail_frame_indexes = {
        last_commit_frame + 1,
        (last_commit_frame + 1 + len(frames) - 1) // 2,
        len(frames) - 1,
    }
    for frame_index in tail_frame_indexes:
        if 0 <= frame_index < len(frames):
            frame_start = _WAL_HEADER_SIZE + frame_index * stride
            for within in (1, 12, 23, 24, 24 + page_size // 2, stride - 1):
                cutoffs.add(frame_start + within)

    accepted = partial_tail_cases = 0
    for index, cutoff in enumerate(sorted(cutoffs)):
        if cutoff < 0 or cutoff > len(wal_bytes):
            continue
        truncated_wal = directory / f"truncate-{index}.sqlite-wal"
        truncated_wal.write_bytes(wal_bytes[:cutoff])
        candidate = Fixture(
            db_path=fixture.db_path,
            wal_path=truncated_wal,
            committed_rows=fixture.committed_rows,
            commit_ends=fixture.commit_ends,
            page_size=fixture.page_size,
            committed_wal_size=fixture.committed_wal_size,
            wal_size_with_uncommitted=fixture.wal_size_with_uncommitted,
        )
        eligible = [state for end, state in commit_states if end <= cutoff]
        expected = eligible[-1] if eligible else []
        output = directory / f"truncate-{index}.out.sqlite"
        result = _accepted_export(candidate, output, expected)
        if result is None:
            raise AssertionError(
                f"WAL prefix of {cutoff} bytes failed to retain its committed snapshot"
            )
        accepted += 1
        if cutoff > _WAL_HEADER_SIZE and (cutoff - _WAL_HEADER_SIZE) % stride:
            if not result.incomplete_tail:
                raise AssertionError(
                    f"partial WAL frame at byte {cutoff} was not reported as an incomplete tail"
                )
            partial_tail_cases += 1

    if not accepted:
        raise AssertionError("truncate matrix accepted no committed WAL prefixes")
    return {
        "cases": len(cutoffs),
        "accepted": accepted,
        "partial_tail_cases": partial_tail_cases,
    }


def _run_checksum_corruption(directory: Path, seed: int) -> dict[str, int]:
    fixture = _make_fixture(directory / "corruption", seed, 4096)
    data, page_size, frames = _read_wal_layout(fixture.wal_path)
    stride = _WAL_FRAME_HEADER_SIZE + page_size
    last_commit_frame = max(
        i for i, (_, db_pages) in enumerate(frames) if db_pages > 0
    )
    if last_commit_frame < 1:
        raise AssertionError("fixture needs a committed history after its first frame")

    # Flip a checksum word on a historical frame while preserving all later
    # commit markers and page data. A reader must classify this as corruption
    # in committed history instead of silently exporting an older state.
    corrupted = bytearray(data)
    frame_index = 0
    checksum_offset = _WAL_HEADER_SIZE + frame_index * stride + 16
    corrupted[checksum_offset] ^= 0x80
    corrupt_wal = directory / "checksum-corrupt.sqlite-wal"
    corrupt_wal.write_bytes(corrupted)
    output = directory / "checksum-corrupt.out.sqlite"
    corrupt_fixture = Fixture(
        db_path=fixture.db_path,
        wal_path=corrupt_wal,
        committed_rows=fixture.committed_rows,
        commit_ends=fixture.commit_ends,
        page_size=fixture.page_size,
        committed_wal_size=fixture.committed_wal_size,
        wal_size_with_uncommitted=fixture.wal_size_with_uncommitted,
    )
    try:
        export_snapshot(corrupt_fixture.db_path, corrupt_fixture.wal_path, output)
    except Exception:
        if output.exists():
            raise AssertionError("corrupted WAL rejection left a visible output file")
    else:
        raise AssertionError("checksum-corrupted committed history was accepted")
    return {"corrupted_committed_frames_rejected": 1}


def verify(
    seed: int = 50,
    page_sizes: Iterable[int] = (512, 4096, 65536),
    *,
    truncate_matrix: bool = False,
    checksum_corruption: bool = False,
) -> dict[str, object]:
    summary: dict[str, object] = {"seed": seed, "page_sizes": []}
    page_results: list[dict[str, object]] = []
    with tempfile.TemporaryDirectory(
        prefix="wal-snapshot-verify-", dir=_PROJECT_DIR
    ) as temporary:
        root = Path(temporary)
        for page_size in page_sizes:
            fixture = _make_fixture(root / f"pages-{page_size}", seed, page_size)
            result = _export_and_check(
                fixture,
                root / f"pages-{page_size}.export.sqlite",
                fixture.committed_rows,
            )
            page_results.append(
                {
                    "page_size": page_size,
                    "committed_rows": len(fixture.committed_rows),
                    "committed_frames": result.committed_frames,
                    "uncommitted_wal_bytes": (
                        fixture.wal_size_with_uncommitted
                        - fixture.committed_wal_size
                    ),
                    "incomplete_tail": result.incomplete_tail,
                }
            )
        summary["page_sizes"] = page_results
        if truncate_matrix:
            summary["truncate_matrix"] = _run_truncate_matrix(root, seed)
        if checksum_corruption:
            summary["checksum_corruption"] = _run_checksum_corruption(root, seed)
    return summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate real SQLite WAL fixtures and verify snapshot exports"
    )
    parser.add_argument("--seed", type=int, default=50)
    parser.add_argument("--page-sizes", default="512,4096,65536")
    parser.add_argument("--truncate-matrix", action="store_true")
    parser.add_argument("--checksum-corruption", action="store_true")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    try:
        page_sizes = tuple(
            int(value.strip()) for value in args.page_sizes.split(",") if value.strip()
        )
        if not page_sizes or any(
            size < 512 or size > 65536 or size & (size - 1)
            for size in page_sizes
        ):
            raise ValueError("page sizes must be powers of two from 512 through 65536")
        summary = verify(
            args.seed,
            page_sizes,
            truncate_matrix=args.truncate_matrix,
            checksum_corruption=args.checksum_corruption,
        )
    except Exception as error:
        parser.exit(1, f"verification failed: {error}\n")
    if args.json:
        print(json.dumps(summary, sort_keys=True))
    else:
        print(f"verified SQLite WAL snapshots: {summary}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
