"""Command-line interface for the prompt boundary benchmark."""

from __future__ import annotations

import argparse
import importlib
import json
import sys
from pathlib import Path
from typing import TextIO

from .evaluate import evaluate
from .models import Scenario
from .scenario import generate_scenarios


def _jsonl(stream: TextIO, description: str) -> list[dict[str, object]]:
    rows: list[dict[str, object]] = []
    for line_number, line in enumerate(stream, start=1):
        if not line.strip():
            continue
        try:
            value = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ValueError(f"{description}:{line_number}: invalid JSON: {exc.msg}") from exc
        if not isinstance(value, dict):
            raise TypeError(f"{description}:{line_number}: each JSONL row must be an object")
        rows.append(value)
    return rows


def _open_input(path: str) -> TextIO:
    return sys.stdin if path == "-" else Path(path).open(encoding="utf-8")


def _write_jsonl(path: str, rows: list[dict[str, object]]) -> None:
    if path == "-":
        _write_rows(sys.stdout, rows)
        return
    with Path(path).open("w", encoding="utf-8", newline="\n") as stream:
        _write_rows(stream, rows)


def _write_rows(stream: TextIO, rows: list[dict[str, object]]) -> None:
    stream.writelines(json.dumps(row, sort_keys=True, ensure_ascii=False) + "\n" for row in rows)


def _load_adapter(spec: str):
    module_name, separator, attribute = spec.partition(":")
    if not separator or not module_name or not attribute:
        raise ValueError("adapter must be specified as module:callable")
    adapter = getattr(importlib.import_module(module_name), attribute, None)
    if not callable(adapter):
        raise TypeError(f"adapter {spec!r} is not callable")
    return adapter


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="prompt-boundary-bench")
    commands = parser.add_subparsers(dest="command", required=True)
    generate = commands.add_parser("generate", help="generate deterministic synthetic scenarios")
    generate.add_argument("--seed", type=int, required=True)
    generate.add_argument("--count", type=int, default=100, help="number of cases per category")
    generate.add_argument("--output", default="-", help="JSONL path, or - for stdout")

    run = commands.add_parser("evaluate", help="score decisions against scenario expectations")
    run.add_argument("--scenarios", required=True, help="scenario JSONL path, or - for stdin")
    decision_source = run.add_mutually_exclusive_group(required=True)
    decision_source.add_argument("--decisions", help="recorded decision JSONL path")
    decision_source.add_argument("--adapter", help="local callable as module:callable")
    run.add_argument("--output", default="-", help="JSON report path, or - for stdout")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "generate":
            cases = generate_scenarios(args.seed, args.count)
            _write_jsonl(args.output, [case.to_dict() for case in cases])
            return 0

        scenario_stream = _open_input(args.scenarios)
        try:
            scenarios = [Scenario.from_dict(row) for row in _jsonl(scenario_stream, args.scenarios)]
        finally:
            if scenario_stream is not sys.stdin:
                scenario_stream.close()

        if args.decisions:
            decision_stream = _open_input(args.decisions)
            try:
                decision_rows = _jsonl(decision_stream, args.decisions)
            finally:
                if decision_stream is not sys.stdin:
                    decision_stream.close()
            decisions: dict[str, str] = {}
            for index, row in enumerate(decision_rows, start=1):
                case_id, outcome = row.get("case_id"), row.get("outcome")
                if not isinstance(case_id, str) or not isinstance(outcome, str):
                    raise TypeError(f"decision row {index}: case_id and outcome must be strings")
                if case_id in decisions:
                    raise ValueError(f"decision row {index}: duplicate case_id {case_id!r}")
                decisions[case_id] = outcome
        else:
            adapter = _load_adapter(args.adapter)
            decisions = {case.case_id: adapter(case) for case in scenarios}
        report = evaluate(scenarios, decisions).to_dict()
        output = json.dumps(report, sort_keys=True, ensure_ascii=False, indent=2) + "\n"
        if args.output == "-":
            sys.stdout.write(output)
        else:
            Path(args.output).write_text(output, encoding="utf-8")
        return 0
    except (OSError, ValueError, TypeError, ImportError, AttributeError) as exc:
        print(f"prompt-boundary-bench: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
