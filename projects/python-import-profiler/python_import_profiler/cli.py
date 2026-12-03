"""Command line interface for Python import-time profiling."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .runner import ProfileError, discover_modules, profile


def _module_file(path: str) -> list[str]:
    modules = []
    try:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeError) as exc:
        raise ProfileError(f"cannot read module list: {exc}") from exc
    for line_number, raw in enumerate(lines, 1):
        name = raw.strip()
        if not name or name.startswith("#"):
            continue
        if not all(part.isidentifier() for part in name.split(".")):
            raise ProfileError(f"invalid module name on line {line_number}: {name!r}")
        modules.append(name)
    return modules


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python-import-profiler")
    inputs = parser.add_argument_group("profile targets")
    inputs.add_argument("--module", action="append", default=[], help="module to import, repeatable")
    inputs.add_argument("--modules-file", help="UTF-8 text file with one dotted module name per line")
    inputs.add_argument("--project-root", help="discover importable modules under a project root")
    parser.add_argument("--path", action="append", default=[], help="additional import search path")
    parser.add_argument("--python", default=sys.executable, help="Python executable used for child processes")
    parser.add_argument("--repeats", type=int, default=3, help="fresh subprocess samples per module")
    parser.add_argument("--timeout", type=float, default=10.0, help="timeout in seconds per child process")
    parser.add_argument("--max-modules", type=int, default=200, help="project-root discovery limit")
    parser.add_argument("--audit-limit", type=int, default=0, help="capture up to 10 audit events per sample")
    parser.add_argument("--output", help="write JSON to this path instead of stdout")
    args = parser.parse_args(argv)

    try:
        paths = list(args.path)
        if args.project_root:
            if args.module or args.modules_file:
                raise ProfileError("choose either --project-root or an explicit module list")
            modules, discovered_paths = discover_modules(args.project_root, limit=args.max_modules)
            paths = discovered_paths + paths
            source_kind = "project_root"
            source_root = args.project_root
        else:
            modules = list(args.module)
            if args.modules_file:
                modules.extend(_module_file(args.modules_file))
            source_kind = "module_list"
            source_root = None
        result = profile(
            modules,
            search_paths=paths,
            repeats=args.repeats,
            timeout=args.timeout,
            python=args.python,
            audit_limit=args.audit_limit,
            source_kind=source_kind,
            source_root=source_root,
        )
        encoded = json.dumps(result, indent=2, sort_keys=True) + "\n"
        if args.output:
            Path(args.output).write_text(encoded, encoding="utf-8")
        else:
            sys.stdout.write(encoded)
    except (ProfileError, OSError, ValueError) as exc:
        parser.error(str(exc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
