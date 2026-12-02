"""Command line entry point."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from .analyzer import analyze_source, default_config


def analyze_tree(root: Path, max_files: int, config: dict[str, Any]) -> dict[str, Any]:
    paths = sorted(root.rglob("*.py"))
    if len(paths) > max_files:
        raise ValueError(f"file count {len(paths)} exceeds limit {max_files}")
    results = []
    for path in paths:
        try:
            source = path.read_text(encoding="utf-8")
        except (OSError, UnicodeError) as exc:
            raise ValueError(f"cannot read {path}: {exc}") from exc
        report = analyze_source(source, path.as_posix(), config)
        results.extend(report["findings"])
    results.sort(key=lambda item: (item["location"]["file"], item["location"]["line"], item["location"]["column"], item["resource"]))
    return {"schema_version": 1, "root": root.as_posix(), "files": len(paths), "findings": results}


def main() -> int:
    parser = argparse.ArgumentParser(description="Trace async resource acquisition and cleanup paths")
    parser.add_argument("path", type=Path)
    parser.add_argument("--config", type=Path, help="JSON resource summary configuration")
    parser.add_argument("--max-files", type=int, default=1000)
    parser.add_argument("--format", choices=("json", "text"), default="json")
    args = parser.parse_args()
    try:
        if args.max_files < 1:
            raise ValueError("--max-files must be positive")
        config = default_config()
        if args.config:
            config = json.loads(args.config.read_text(encoding="utf-8"))
        if args.path.is_file():
            report = analyze_source(args.path.read_text(encoding="utf-8"), args.path.as_posix(), config)
            report["files"] = 1
        elif args.path.is_dir():
            report = analyze_tree(args.path, args.max_files, config)
        else:
            raise ValueError(f"path does not exist: {args.path}")
        if args.format == "json":
            print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        else:
            for item in report["findings"]:
                loc = item["location"]
                exit_info = item["exit"]
                print(f"{loc['file']}:{loc['line']}:{loc['column']}: {item['confidence']} {item['kind']} {item['resource']} leaks on {exit_info['kind']} at line {exit_info['line']}")
            if not report["findings"]:
                print("No async resource leaks found.")
        return 1 if report["findings"] else 0
    except (OSError, ValueError, TypeError, KeyError, json.JSONDecodeError) as exc:
        print(json.dumps({"schema_version": 1, "error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
