"""Command-line interface for static Python bytecode analysis."""

from __future__ import annotations

import argparse
import importlib.util
import json
import marshal
import platform
import sys
import tokenize
from pathlib import Path
from types import CodeType

from .analyzer import analyze_code


def _load_source(path: Path) -> CodeType:
    with tokenize.open(path) as source_file:
        source = source_file.read()
    return compile(source, str(path), "exec", dont_inherit=True, optimize=0)


def _load_pyc(path: Path) -> CodeType:
    payload = path.read_bytes()
    header_size = 16
    if len(payload) < header_size:
        raise ValueError("compiled bytecode file is shorter than its 16-byte header")
    if payload[:4] != importlib.util.MAGIC_NUMBER:
        raise ValueError("compiled bytecode file was produced by a different Python version")

    flags = int.from_bytes(payload[4:8], "little")
    if flags & ~0b11:
        raise ValueError(f"compiled bytecode file has unsupported header flags 0x{flags:x}")

    try:
        code = marshal.loads(payload[header_size:])
    except (EOFError, ValueError, TypeError) as error:
        raise ValueError(f"invalid marshalled code object: {error}") from error
    if not isinstance(code, CodeType):
        raise TypeError("compiled bytecode payload does not contain a code object")
    return code


def _collect_reports(root_code: CodeType) -> list[dict[str, object]]:
    reports: list[dict[str, object]] = []
    pending: list[tuple[CodeType, tuple[int, ...], tuple[str, ...]]] = [
        (root_code, (), ("<module>",))
    ]
    while pending:
        code, const_path, code_path = pending.pop()
        reports.append(
            {
                "const_path": list(const_path),
                "name": code.co_name,
                "qualname": getattr(code, "co_qualname", code.co_name),
                "firstlineno": code.co_firstlineno,
                "analysis": analyze_code(code, code_path=code_path),
            }
        )
        children = [
            (constant, const_path + (index,), code_path + (constant.co_name,))
            for index, constant in enumerate(code.co_consts)
            if isinstance(constant, CodeType)
        ]
        pending.extend(reversed(children))
    return reports


def analyze_path(path: Path, kind: str = "auto") -> dict[str, object]:
    """Analyze source or a current-interpreter ``.pyc`` without executing it."""
    selected_kind = kind
    if selected_kind == "auto":
        selected_kind = "pyc" if path.suffix == ".pyc" else "source"
    if selected_kind not in {"source", "pyc"}:
        raise ValueError(f"unsupported input kind {selected_kind!r}")
    if selected_kind == "pyc":
        code = _load_pyc(path)
    else:
        code = _load_source(path)

    return {
        "format_version": 1,
        "python": {
            "implementation": platform.python_implementation(),
            "version": platform.python_version(),
        },
        "input": {"path": str(path), "kind": selected_kind},
        "codes": _collect_reports(code),
    }


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="bytecode-cfg",
        description="Build control-flow graphs and infer stack-depth ranges without executing code.",
    )
    parser.add_argument("path", type=Path, help="Python source file or compiled .pyc file")
    parser.add_argument(
        "--kind",
        choices=("auto", "source", "pyc"),
        default="auto",
        help="input format, inferred from the .pyc suffix by default",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        report = analyze_path(args.path, args.kind)
    except (OSError, SyntaxError, TypeError, UnicodeError, ValueError) as error:
        print(f"bytecode-cfg: {error}", file=sys.stderr)
        return 2

    json.dump(report, sys.stdout, sort_keys=True, indent=2)
    sys.stdout.write("\n")
    return 0
