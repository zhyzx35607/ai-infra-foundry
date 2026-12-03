"""Command-line interface and end-to-end verifier for OCI rootfs materialization."""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path
from typing import Any

from .layout import materialize
from .synthetic import (
    create_corrupt_layout,
    create_traversal_layout,
    create_valid_layout,
)


def _print_json(value: Any) -> None:
    print(json.dumps(value, sort_keys=True, default=str))


def _read_tree(root: Path) -> dict[str, bytes]:
    files: dict[str, bytes] = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            raise AssertionError(f"materialized tree contains symlink {path}")
        if path.is_file():
            files[path.relative_to(root).as_posix()] = path.read_bytes()
    return files


def _must_fail_without_publish(layout: Path, destination: Path, boundary: Path) -> None:
    try:
        materialize(layout, destination)
    except ValueError:
        pass
    else:
        raise AssertionError(f"invalid layout unexpectedly materialized: {layout}")
    if destination.exists() or destination.is_symlink():
        raise AssertionError(f"failed materialization published {destination}")
    escaped = boundary.rglob("escaped-from-layer.txt")
    if next(escaped, None) is not None:
        raise AssertionError("traversal member wrote outside the materialization destination")


def verify(seed: int) -> dict[str, Any]:
    """Exercise valid overlays, digest validation, and hostile path rejection."""
    project_dir = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix=".verify-", dir=project_dir) as temporary:
        boundary = Path(temporary)

        valid_layout = boundary / "valid" / "layout"
        valid_rootfs = boundary / "valid" / "published-rootfs"
        valid_layout.parent.mkdir()
        expected = create_valid_layout(valid_layout, seed)
        metadata = materialize(valid_layout, valid_rootfs)
        actual = _read_tree(valid_rootfs)
        if actual != expected:
            raise AssertionError(
                f"merged tree mismatch: expected {sorted(expected)}, got {sorted(actual)}"
            )

        corrupt_layout = boundary / "corrupt" / "layout"
        corrupt_rootfs = boundary / "corrupt" / "published-rootfs"
        corrupt_layout.parent.mkdir()
        create_corrupt_layout(corrupt_layout, seed)
        _must_fail_without_publish(corrupt_layout, corrupt_rootfs, boundary / "corrupt")

        traversal_area = boundary / "traversal"
        traversal_layout = traversal_area / "layout"
        traversal_rootfs = traversal_area / "published-rootfs"
        traversal_area.mkdir()
        create_traversal_layout(traversal_layout)
        _must_fail_without_publish(traversal_layout, traversal_rootfs, boundary)

        return {
            "status": "ok",
            "seed": seed,
            "files": sorted(expected),
            "layers": len(metadata.get("layers", [])) if isinstance(metadata, dict) else None,
            "digest_corruption_rejected": True,
            "traversal_rejected_without_writes": True,
            "failed_outputs_unpublished": True,
        }


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="oci-rootfs")
    commands = parser.add_subparsers(dest="command", required=True)

    materialize_parser = commands.add_parser(
        "materialize", help="validate an OCI layout and publish its merged rootfs"
    )
    materialize_parser.add_argument("layout", type=Path, help="local OCI image layout")
    materialize_parser.add_argument("destination", type=Path, help="rootfs output path")
    materialize_parser.add_argument("--max-blob-size", type=int, default=2 * 1024**3)
    materialize_parser.add_argument("--max-layer-member-size", type=int, default=512 * 1024**2)
    materialize_parser.add_argument("--max-uncompressed-layer-size", type=int, default=8 * 1024**3)

    verify_parser = commands.add_parser(
        "verify", help="run deterministic synthetic materialization checks"
    )
    verify_parser.add_argument("--seed", type=int, default=47)

    generate_parser = commands.add_parser(
        "generate", help="write a synthetic OCI layout with whiteout scenarios"
    )
    generate_parser.add_argument("layout", type=Path, help="new layout directory")
    generate_parser.add_argument("--seed", type=int, default=47)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "materialize":
            report = materialize(
                args.layout,
                args.destination,
                max_blob_size=args.max_blob_size,
                max_layer_member_size=args.max_layer_member_size,
                max_uncompressed_layer_size=args.max_uncompressed_layer_size,
            )
            _print_json(
                {
                    "status": "materialized",
                    "destination": str(args.destination),
                    "metadata": report,
                }
            )
        elif args.command == "verify":
            _print_json(verify(args.seed))
        else:
            args.layout.mkdir(parents=True, exist_ok=False)
            expected = create_valid_layout(args.layout, args.seed)
            _print_json(
                {"status": "generated", "layout": str(args.layout), "files": sorted(expected)}
            )
        return 0
    except Exception as error:
        print(f"oci-rootfs: {error}", file=sys.stderr)
        return 1
