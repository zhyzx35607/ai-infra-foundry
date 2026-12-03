"""JSONL command-line adapter for the speculative decoding reference."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any, BinaryIO

from .runtime import ProtocolError, decode_record

MAX_LINE_BYTES = 16 * 1024 * 1024
_MAX_ERROR_CHARS = 512


def _reject_json_constant(value: str) -> None:
    raise ProtocolError(f"invalid JSON numeric constant {value}")


def _parse_line(raw: bytes, line_number: int) -> dict[str, Any]:
    if len(raw.rstrip(b"\r\n")) > MAX_LINE_BYTES:
        raise ProtocolError(f"line {line_number}: record exceeds {MAX_LINE_BYTES} bytes")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as error:
        raise ProtocolError(f"line {line_number}: input is not valid UTF-8") from error
    try:
        return json.loads(text, parse_constant=_reject_json_constant)
    except (ValueError, RecursionError) as error:
        raise ProtocolError(f"line {line_number}: invalid JSON: {error}") from error


def process_stream(source: BinaryIO, output: Any) -> int:
    line_number = 0
    while True:
        raw = source.readline(MAX_LINE_BYTES + 1)
        if not raw:
            return 0
        line_number += 1
        if len(raw) > MAX_LINE_BYTES:
            raise ProtocolError(f"line {line_number}: record exceeds {MAX_LINE_BYTES} bytes")
        value = _parse_line(raw, line_number)
        result = decode_record(value)
        output.write(json.dumps(result, allow_nan=False, separators=(",", ":")))
        output.write("\n")
        output.flush()


def _argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Decode speculative-draft JSONL records")
    parser.add_argument("--input", type=Path, help="read JSONL from this file instead of standard input")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _argument_parser().parse_args(argv)
    try:
        if args.input is None:
            return process_stream(sys.stdin.buffer, sys.stdout)
        with args.input.open("rb") as source:
            return process_stream(source, sys.stdout)
    except (OSError, ProtocolError, RuntimeError) as error:
        message = str(error).replace("\n", " ")[:_MAX_ERROR_CHARS]
        print(f"speculative-decoding: {message}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
