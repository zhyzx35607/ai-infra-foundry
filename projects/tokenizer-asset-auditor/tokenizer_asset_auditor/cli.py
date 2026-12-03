"""Command-line interface for the tokenizer asset auditor."""

from __future__ import annotations

import argparse
import json
import math
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from .audit import add_findings, audit_assets, input_error_report
from .reader import AssetError, Limits, load_assets, load_fixtures
from .reference import round_trip_findings


def _positive_int(value: str) -> int:
    try:
        parsed = int(value, 10)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be a positive integer") from error
    if parsed <= 0 or parsed >= sys.maxsize:
        raise argparse.ArgumentTypeError("must be a positive integer below the platform size limit")
    return parsed


def _positive_float(value: str) -> float:
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be a positive number") from error
    if parsed <= 0 or not math.isfinite(parsed):
        raise argparse.ArgumentTypeError("must be a finite positive number")
    return parsed


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Audit tokenizer vocabulary and BPE merge assets")
    parser.add_argument("asset", type=Path, help="UTF-8 JSON vocabulary-and-merges document")
    parser.add_argument("--json", action="store_true", help="emit stable JSON report")
    parser.add_argument("--max-file-bytes", type=_positive_int, default=16 * 1024 * 1024)
    parser.add_argument("--max-tokens", type=_positive_int, default=1_000_000)
    parser.add_argument("--max-merges", type=_positive_int, default=1_000_000)
    parser.add_argument("--max-token-bytes", type=_positive_int, default=16 * 1024)
    parser.add_argument("--fixtures", type=Path, help="bounded JSONL text fixtures")
    parser.add_argument(
        "--reference-encoder", help="local executable command implementing JSONL protocol"
    )
    parser.add_argument("--max-fixture-file-bytes", type=_positive_int, default=4 * 1024 * 1024)
    parser.add_argument("--max-fixtures", type=_positive_int, default=10_000)
    parser.add_argument("--max-fixture-text-bytes", type=_positive_int, default=64 * 1024)
    parser.add_argument("--max-reference-output-bytes", type=_positive_int, default=8 * 1024 * 1024)
    parser.add_argument("--reference-timeout-seconds", type=_positive_float, default=10.0)
    return parser


def _emit(report: dict[str, Any], as_json: bool) -> None:
    if as_json:
        print(json.dumps(report, ensure_ascii=False, sort_keys=True, separators=(",", ":")))
        return
    print(f"Status: {report['status']}")
    counts = report["asset_counts"]
    if counts is not None:
        print(
            f"Assets: {counts['tokens']} tokens ({counts['parsed_tokens']} parsed), "
            f"{counts['merges']} merges ({counts['parsed_merges']} parsed), "
            f"{counts['fixtures']} fixtures"
        )
    summary = report["summary"]
    print(
        f"Findings: {summary['error']} errors, {summary['warning']} warnings, "
        f"{summary['info']} info"
    )
    for finding in report["findings"]:
        location = finding["asset"]
        if "index" in finding:
            location += f"[{finding['index']}]"
        print(f"{finding['severity']}: {finding['code']} at {location}: {finding['message']}")
    if not report["findings"]:
        print("No consistency issues found")


def _append_fatal(report: dict[str, Any], error: AssetError) -> None:
    diagnostic: dict[str, Any] = {
        "code": error.code,
        "severity": "error",
        "asset": error.asset,
        "message": str(error),
    }
    if error.index is not None:
        diagnostic["index"] = error.index
    add_findings(report, [diagnostic])
    report["status"] = "invalid"


def main(argv: Sequence[str] | None = None) -> int:
    parser = _parser()
    args = parser.parse_args(argv)
    if (args.fixtures is None) != (args.reference_encoder is None):
        parser.error("--fixtures and --reference-encoder must be supplied together")
    limits = Limits(
        max_file_bytes=args.max_file_bytes,
        max_tokens=args.max_tokens,
        max_merges=args.max_merges,
        max_token_bytes=args.max_token_bytes,
        max_fixture_file_bytes=args.max_fixture_file_bytes,
        max_fixtures=args.max_fixtures,
        max_fixture_text_bytes=args.max_fixture_text_bytes,
        max_reference_output_bytes=args.max_reference_output_bytes,
        reference_timeout_seconds=args.reference_timeout_seconds,
    )
    try:
        assets = load_assets(args.asset, limits)
    except AssetError as error:
        _emit(input_error_report(error.code, str(error), error.asset, error.index), args.json)
        return 2

    report = audit_assets(assets)
    report["asset_counts"]["fixtures"] = 0
    if args.fixtures is not None and args.reference_encoder is not None:
        try:
            fixtures = load_fixtures(args.fixtures, limits)
            report["asset_counts"]["fixtures"] = len(fixtures)
            extra_findings = round_trip_findings(assets, fixtures, args.reference_encoder, limits)
            add_findings(report, extra_findings)
        except AssetError as error:
            _append_fatal(report, error)
            _emit(report, args.json)
            return 2

    _emit(report, args.json)
    return 1 if report["summary"]["error"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
