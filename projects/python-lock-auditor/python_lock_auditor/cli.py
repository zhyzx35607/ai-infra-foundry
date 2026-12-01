"""CLI entry point for offline dependency audits."""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import replace
from pathlib import Path

from .analyzer import analyze
from .parsing import InputError, parse_lock, parse_project


def _pairs(values: list[str], label: str) -> dict[str, str]:
    result = {}
    for value in values:
        if "=" not in value:
            raise ValueError(f"{label} must use KEY=VALUE: {value!r}")
        key, item = value.split("=", 1)
        if not key:
            raise ValueError(f"{label} key cannot be empty")
        result[key] = item
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit Python lock consistency without installation or execution")
    parser.add_argument("--project", type=Path, required=True, help="project directory or pyproject.toml")
    parser.add_argument("--lock", type=Path, help="lockfile path, auto-detected when omitted")
    parser.add_argument("--env", action="append", default=[], metavar="KEY=VALUE", help="override marker environment")
    parser.add_argument("--extra", action="append", default=[], help="activate an optional dependency group")
    parser.add_argument("--fail-on", choices=("never", "warning", "error"), default="error",
                        help="minimum finding severity that returns status 1")
    parser.add_argument("--severity", action="append", default=[], metavar="CODE=LEVEL",
                        help="override a finding severity with error, warning, or info")
    args = parser.parse_args(argv)
    try:
        project_file = args.project / "pyproject.toml" if args.project.is_dir() else args.project
        root = project_file.parent
        declarations, _ = parse_project(project_file)
        lock_path = args.lock or next((root / name for name in
            ("poetry.lock", "pdm.lock", "Pipfile.lock", "lock.json", "requirements.lock")
            if (root / name).is_file()), None)
        if lock_path is None and (root / "requirements.txt").is_file():
            lock_path = root / "requirements.txt"
        if lock_path is None:
            raise InputError("missing-lockfile", "no supported lockfile found", str(root))
        packages = parse_lock(lock_path)
        if lock_path.name == "Pipfile.lock":
            selected = {value.lower().replace("_", "-") for value in args.extra}
            packages = [item for item in packages if not item.marker or
                        (item.marker.startswith("pipenv:") and item.marker[7:] in selected)]
            packages = [replace(item, marker="") for item in packages]
        policy = _pairs(args.severity, "severity")
        if any(level not in {"error", "warning", "info"} for level in policy.values()):
            raise ValueError("severity levels must be error, warning, or info")
        report = analyze(declarations, packages, _pairs(args.env, "environment"), set(args.extra), policy)
    except InputError as exc:
        report = {"diagnostics": [{"code": exc.code, "location": exc.source, "message": exc.message}],
                  "findings": [], "graph": {"nodes": [], "edges": [], "cycles": []},
                  "summary": {"direct": 0, "transitive": 0, "locked": 0}}
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 2
    except (OSError, ValueError) as exc:
        report = {"diagnostics": [{"code": "invalid-input", "message": str(exc)}], "findings": [],
                  "graph": {"nodes": [], "edges": [], "cycles": []},
                  "summary": {"direct": 0, "transitive": 0, "locked": 0}}
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 2
    print(json.dumps(report, sort_keys=True, separators=(",", ":")))
    threshold = {"never": 4, "warning": 2, "error": 1}[args.fail_on]
    rank = {"info": 1, "warning": 2, "error": 3}
    return 1 if any(rank[item["severity"]] >= threshold for item in report["findings"]) else 0


if __name__ == "__main__":
    sys.exit(main())
