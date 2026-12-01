#!/usr/bin/env python3
"""Read-only integrity audit for filesystem-backed content-addressed stores."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import stat
import sys
from collections import defaultdict
from pathlib import Path, PurePosixPath
from typing import Any

ALGORITHMS = ("sha1", "sha256", "sha512", "blake2b", "blake2s")
CHUNK_SIZE = 1024 * 1024


class AuditError(Exception):
    """An input or configured limit prevents a complete scan."""


def valid_digest(value: str, algorithm: str) -> bool:
    try:
        expected_size = hashlib.new(algorithm).digest_size * 2
    except ValueError as error:
        raise AuditError(f"unsupported hash algorithm: {algorithm}") from error
    return len(value) == expected_size and all(char in "0123456789abcdefABCDEF" for char in value)


def digest_file(path: Path, algorithm: str, max_bytes: int) -> str:
    hasher = hashlib.new(algorithm)
    total = 0
    with path.open("rb") as stream:
        while chunk := stream.read(CHUNK_SIZE):
            total += len(chunk)
            if total > max_bytes:
                raise AuditError("object exceeds byte limit")
            hasher.update(chunk)
    return hasher.hexdigest()


def manifest_references(path: Path, algorithm: str, max_entries: int, max_bytes: int) -> tuple[set[str], list[str]]:
    references: set[str] = set()
    malformed: list[str] = []
    consumed = 0
    entries = 0
    with path.open("rb") as stream:
        for line_number, raw_line in enumerate(stream, 1):
            consumed += len(raw_line)
            if consumed > max_bytes:
                raise AuditError("manifest byte limit exceeded")
            if not raw_line.strip():
                continue
            entries += 1
            if entries > max_entries:
                raise AuditError("manifest entry limit exceeded")
            try:
                item = json.loads(raw_line)
            except (UnicodeDecodeError, json.JSONDecodeError):
                malformed.append(f"manifest:line:{line_number}")
                continue
            digest = item.get("digest") if isinstance(item, dict) else None
            if not isinstance(digest, str) or not valid_digest(digest, algorithm):
                malformed.append(f"manifest:line:{line_number}")
                continue
            references.add(digest.lower())
    return references, malformed


def audit(store: Path, manifest: Path, algorithm: str = "sha256", *, max_objects: int = 1_000_000,
          max_manifest_entries: int = 1_000_000, max_manifest_bytes: int = 16 * 1024 * 1024,
          max_object_bytes: int = 4 * 1024 * 1024 * 1024) -> dict[str, Any]:
    for name, limit in (("max_objects", max_objects), ("max_manifest_entries", max_manifest_entries),
                        ("max_manifest_bytes", max_manifest_bytes), ("max_object_bytes", max_object_bytes)):
        if limit <= 0:
            raise AuditError(f"{name} must be positive")
    try:
        digest_size = hashlib.new(algorithm).digest_size * 2
    except ValueError as error:
        raise AuditError(f"unsupported hash algorithm: {algorithm}") from error

    root = store.resolve(strict=True)
    if not root.is_dir():
        raise AuditError("store must be a directory")
    references, malformed = manifest_references(manifest, algorithm, max_manifest_entries, max_manifest_bytes)
    object_paths: dict[str, list[str]] = defaultdict(list)
    corrupt: list[dict[str, str]] = []
    unreadable: list[dict[str, str]] = []
    scanned_objects = 0

    def on_walk_error(error: OSError) -> None:
        malformed.append(f"walk:{Path(error.filename or '').name}")

    for directory, child_dirs, filenames in os.walk(root, topdown=True, followlinks=False, onerror=on_walk_error):
        directory_path = Path(directory)
        safe_dirs = []
        for child in sorted(child_dirs):
            child_path = directory_path / child
            try:
                mode = child_path.lstat().st_mode
            except OSError as error:
                unreadable.append({"path": child_path.relative_to(root).as_posix(), "error": str(error)})
                continue
            if stat.S_ISLNK(mode):
                malformed.append(child_path.relative_to(root).as_posix())
            elif stat.S_ISDIR(mode):
                safe_dirs.append(child)
            else:
                malformed.append(child_path.relative_to(root).as_posix())
        child_dirs[:] = safe_dirs
        for filename in sorted(filenames):
            path = directory_path / filename
            relative = path.relative_to(root).as_posix()
            try:
                mode = path.lstat().st_mode
            except OSError as error:
                unreadable.append({"path": relative, "error": str(error)})
                continue
            if stat.S_ISLNK(mode) or not stat.S_ISREG(mode):
                malformed.append(relative)
                continue
            if scanned_objects >= max_objects:
                raise AuditError("object count limit exceeded")
            scanned_objects += 1
            parts = PurePosixPath(relative).parts
            digest = "".join(parts) if len(parts) == 2 else ""
            if len(parts) != 2 or len(parts[0]) != 2 or len(digest) != digest_size or not valid_digest(digest, algorithm):
                malformed.append(relative)
                continue
            try:
                actual = digest_file(path, algorithm, max_object_bytes)
            except (OSError, AuditError) as error:
                unreadable.append({"path": relative, "error": str(error)})
                continue
            expected = digest.lower()
            if actual != expected:
                corrupt.append({"path": relative, "expected": expected, "actual": actual})
            object_paths[actual].append(relative)

    present = set(object_paths)
    duplicates = [{"digest": digest, "paths": sorted(paths)}
                  for digest, paths in sorted(object_paths.items()) if len(paths) > 1]
    malformed.sort()
    unreadable.sort(key=lambda item: item["path"])
    corrupt.sort(key=lambda item: item["path"])
    return {
        "algorithm": algorithm,
        "scanned_objects": scanned_objects,
        "referenced": sorted(references),
        "missing": sorted(references - present),
        "duplicates": duplicates,
        "unreachable": sorted(present - references),
        "malformed_paths": malformed,
        "unreadable": unreadable,
        "corrupt": corrupt,
    }


def parser() -> argparse.ArgumentParser:
    result = argparse.ArgumentParser(description=__doc__)
    result.add_argument("--store", type=Path, required=True)
    result.add_argument("--manifest", type=Path, required=True, help="JSONL records with a digest string field")
    result.add_argument("--algorithm", choices=ALGORITHMS, default="sha256")
    result.add_argument("--max-objects", type=int, default=1_000_000)
    result.add_argument("--max-manifest-entries", type=int, default=1_000_000)
    result.add_argument("--max-manifest-bytes", type=int, default=16 * 1024 * 1024)
    result.add_argument("--max-object-bytes", type=int, default=4 * 1024 * 1024 * 1024)
    return result


def main() -> int:
    args = parser().parse_args()
    try:
        report = audit(args.store, args.manifest, args.algorithm, max_objects=args.max_objects,
                       max_manifest_entries=args.max_manifest_entries, max_manifest_bytes=args.max_manifest_bytes,
                       max_object_bytes=args.max_object_bytes)
    except (AuditError, OSError) as error:
        print(json.dumps({"error": str(error)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
