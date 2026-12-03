"""Command-line interface for Python parser bounds analysis."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from .analyzer import analyze_source


def _source_files(inputs: list[str]) -> tuple[list[Path], list[dict[str, str]]]:
    files: dict[Path, Path] = {}
    errors: list[dict[str, str]] = []
    for value in inputs:
        path = Path(value)
        if not path.exists():
            errors.append({"file": value, "message": "path does not exist"})
            continue
        if path.is_dir():
            candidates = sorted(path.rglob("*.py"), key=lambda item: item.as_posix())
        else:
            candidates = [path]
        for candidate in candidates:
            files.setdefault(candidate.resolve(), candidate)
    return sorted(files.values(), key=lambda item: item.as_posix()), errors


def _analyze(paths: list[Path], initial_errors: list[dict[str, str]]) -> dict[str, Any]:
    report: dict[str, Any] = {"files": [], "findings": [], "errors": list(initial_errors)}
    for path in paths:
        name = path.as_posix()
        try:
            source = path.read_text(encoding="utf-8")
        except (OSError, UnicodeError) as exc:
            report["errors"].append({"file": name, "message": str(exc)})
            continue
        try:
            analyzed = analyze_source(source, filename=name)
        except SyntaxError as exc:
            report["errors"].append(
                {"file": name, "line": exc.lineno, "message": exc.msg or "invalid Python syntax"}
            )
            continue
        report["files"].append(name)
        report["findings"].extend(analyzed["findings"])
    report["findings"].sort(
        key=lambda item: (
            item["file"],
            item["line"],
            item["column"],
            item["sink"],
            item["expression"],
        )
    )
    report["errors"].sort(key=lambda item: (item["file"], item.get("line") or 0, item["message"]))
    return report


def _format_text(report: dict[str, Any]) -> str:
    lines: list[str] = []
    for finding in report["findings"]:
        bound = f"bound<={finding['bound']}" if finding["bound"] is not None else "bound=unknown"
        expression = finding["expression"]
        reason = finding["reason"]
        lines.append(
            f"{finding['file']}:{finding['line']}:{finding['column']}: "
            f"{finding['status']} {finding['sink']} ({bound}, confidence={finding['confidence']}) "
            f"{expression} — {reason}"
        )
    for error in report["errors"]:
        location = f":{error['line']}" if error.get("line") else ""
        lines.append(f"{error['file']}{location}: error: {error['message']}")
    if not lines:
        lines.append("No parser-bound findings.")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Find attacker-controlled lengths and offsets in Python binary parsers"
    )
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan recursively")
    parser.add_argument(
        "--format", choices=("json", "text"), default="json", help="report format (default: json)"
    )
    args = parser.parse_args(argv)

    paths, errors = _source_files(args.paths)
    report = _analyze(paths, errors)
    if args.format == "json":
        json.dump(report, sys.stdout, indent=2, sort_keys=True)
        sys.stdout.write("\n")
    else:
        sys.stdout.write(_format_text(report))
    return 1 if report["errors"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
