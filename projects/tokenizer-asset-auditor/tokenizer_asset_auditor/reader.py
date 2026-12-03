"""Bounded reader for the tokenizer asset interchange format."""

from __future__ import annotations

import io
import json
import math
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any

UINT32_MAX = (1 << 32) - 1


@dataclass(frozen=True)
class Limits:
    max_file_bytes: int = 16 * 1024 * 1024
    max_tokens: int = 1_000_000
    max_merges: int = 1_000_000
    max_token_bytes: int = 16 * 1024
    max_fixture_file_bytes: int = 4 * 1024 * 1024
    max_fixtures: int = 10_000
    max_fixture_text_bytes: int = 64 * 1024
    max_reference_output_bytes: int = 8 * 1024 * 1024
    reference_timeout_seconds: float = 10.0

    def __post_init__(self) -> None:
        integer_bounds = (
            self.max_file_bytes,
            self.max_tokens,
            self.max_merges,
            self.max_token_bytes,
            self.max_fixture_file_bytes,
            self.max_fixtures,
            self.max_fixture_text_bytes,
            self.max_reference_output_bytes,
        )
        if any(
            isinstance(value, bool) or not isinstance(value, int) or value <= 0
            for value in integer_bounds
        ):
            raise ValueError("all integer limits must be positive integers")
        if any(value >= sys.maxsize for value in integer_bounds):
            raise ValueError("integer limits must not exceed the platform size limit")
        timeout = self.reference_timeout_seconds
        try:
            timeout_value = float(timeout)
        except (OverflowError, TypeError, ValueError):
            timeout_value = math.inf
        if (
            isinstance(timeout, bool)
            or not isinstance(timeout, (int, float))
            or timeout_value <= 0
            or not math.isfinite(timeout_value)
        ):
            raise ValueError("reference timeout must be a finite positive number")


class AssetError(ValueError):
    """A bounded, reportable input or reference-encoder failure."""

    def __init__(self, code: str, message: str, asset: str = "input", index: int | None = None):
        super().__init__(message)
        self.code = code
        self.asset = asset
        self.index = index


@dataclass(frozen=True)
class Token:
    text: str
    token_id: int
    index: int


@dataclass(frozen=True)
class Merge:
    left: str
    right: str
    rank: int
    index: int

    @property
    def result(self) -> str:
        return self.left + self.right


@dataclass(frozen=True)
class Assets:
    tokens: tuple[Token, ...]
    merges: tuple[Merge, ...]
    findings: tuple[dict[str, Any], ...]
    token_count: int
    merge_count: int


def _finding(code: str, asset: str, message: str, index: int, **details: Any) -> dict[str, Any]:
    return {
        "code": code,
        "severity": "error",
        "asset": asset,
        "index": index,
        "message": message,
        **details,
    }


def _object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise AssetError("INPUT_DUPLICATE_JSON_KEY", "JSON object contains a duplicate key")
        result[key] = value
    return result


def _reject_constant(value: str) -> None:
    raise AssetError("INPUT_MALFORMED", f"invalid JSON numeric constant {value}")


def _read_bounded(path: str | Path, maximum: int, asset: str) -> bytes:
    source = Path(path)
    try:
        with source.open("rb") as stream:
            data = stream.read(maximum + 1)
    except OSError as error:
        reason = error.strerror or "read failed"
        raise AssetError("INPUT_READ_ERROR", f"cannot read {asset}: {reason}", asset) from error
    if len(data) > maximum:
        raise AssetError("INPUT_LIMIT", f"{asset} exceeds {maximum} bytes", asset)
    return data


def _decode_json(data: bytes, asset: str) -> Any:
    try:
        return json.loads(
            data.decode("utf-8"), object_pairs_hook=_object_pairs, parse_constant=_reject_constant
        )
    except AssetError as error:
        if error.asset == "input":
            error.asset = asset
        raise
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError) as error:
        raise AssetError(
            "INPUT_MALFORMED", f"{asset} is not valid bounded UTF-8 JSON", asset
        ) from error


def _text_bytes(value: Any) -> bytes | None:
    if not isinstance(value, str) or not value:
        return None
    try:
        return value.encode("utf-8", errors="strict")
    except UnicodeEncodeError:
        return None


def _uint32(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= UINT32_MAX


def load_assets(path: str | Path, limits: Limits | None = None) -> Assets:
    """Load one version-1 document while retaining bounded record diagnostics."""
    bounds = limits or Limits()
    data = _read_bounded(path, bounds.max_file_bytes, "vocabulary-and-merges")
    document = _decode_json(data, "vocabulary-and-merges")
    if not isinstance(document, dict):
        raise AssetError(
            "INPUT_MALFORMED", "document must be a JSON object", "vocabulary-and-merges"
        )
    unknown = set(document) - {"format_version", "tokens", "merges"}
    if unknown:
        raise AssetError(
            "INPUT_MALFORMED", "document contains unsupported fields", "vocabulary-and-merges"
        )
    version = document.get("format_version")
    if isinstance(version, bool) or not isinstance(version, int) or version != 1:
        raise AssetError(
            "INPUT_MALFORMED", "format_version must be integer 1", "vocabulary-and-merges"
        )
    raw_tokens, raw_merges = document.get("tokens"), document.get("merges")
    if not isinstance(raw_tokens, list) or not isinstance(raw_merges, list):
        raise AssetError(
            "INPUT_MALFORMED", "tokens and merges must be arrays", "vocabulary-and-merges"
        )
    if len(raw_tokens) > bounds.max_tokens:
        raise AssetError("INPUT_LIMIT", f"token count exceeds limit {bounds.max_tokens}", "tokens")
    if len(raw_merges) > bounds.max_merges:
        raise AssetError("INPUT_LIMIT", f"merge count exceeds limit {bounds.max_merges}", "merges")

    findings: list[dict[str, Any]] = []
    tokens: list[Token] = []
    first_token: dict[str, int] = {}
    first_id: dict[int, int] = {}
    for index, record in enumerate(raw_tokens):
        if not isinstance(record, dict) or set(record) != {"token", "id"}:
            findings.append(
                _finding(
                    "INPUT_MALFORMED_RECORD",
                    "tokens",
                    "token record must contain exactly token and id",
                    index,
                )
            )
            continue
        text = record["token"]
        token_id = record["id"]
        encoded = _text_bytes(text)
        if encoded is None or len(encoded) > bounds.max_token_bytes or not _uint32(token_id):
            findings.append(
                _finding(
                    "INPUT_MALFORMED_RECORD",
                    "tokens",
                    "token must be non-empty valid UTF-8 within the byte limit and id must be uint32",
                    index,
                )
            )
            continue
        tokens.append(Token(text, token_id, index))
        if text in first_token:
            findings.append(
                _finding(
                    "ASSET_DUPLICATE_TOKEN",
                    "tokens",
                    "token string appears more than once",
                    index,
                    token=text,
                    first_index=first_token[text],
                )
            )
        else:
            first_token[text] = index
        if token_id in first_id:
            findings.append(
                _finding(
                    "ASSET_DUPLICATE_ID",
                    "tokens",
                    "token ID appears more than once",
                    index,
                    token_id=token_id,
                    first_index=first_id[token_id],
                )
            )
        else:
            first_id[token_id] = index

    merges: list[Merge] = []
    first_pair: dict[tuple[str, str], int] = {}
    first_rank: dict[int, int] = {}
    for index, record in enumerate(raw_merges):
        if not isinstance(record, dict) or set(record) != {"left", "right", "rank"}:
            findings.append(
                _finding(
                    "INPUT_MALFORMED_RECORD",
                    "merges",
                    "merge record must contain exactly left, right, and rank",
                    index,
                )
            )
            continue
        left, right, rank = record["left"], record["right"], record["rank"]
        left_bytes, right_bytes = _text_bytes(left), _text_bytes(right)
        if (
            left_bytes is None
            or right_bytes is None
            or len(left_bytes) > bounds.max_token_bytes
            or len(right_bytes) > bounds.max_token_bytes
            or len(left_bytes) + len(right_bytes) > bounds.max_token_bytes
            or not _uint32(rank)
        ):
            findings.append(
                _finding(
                    "INPUT_MALFORMED_RECORD",
                    "merges",
                    "merge operands must be non-empty valid UTF-8 within the combined byte limit and rank must be uint32",
                    index,
                )
            )
            continue
        merge = Merge(left, right, rank, index)
        merges.append(merge)
        pair = (left, right)
        if pair in first_pair:
            findings.append(
                _finding(
                    "MERGE_DUPLICATE_PAIR",
                    "merges",
                    "merge operand pair appears more than once",
                    index,
                    left=left,
                    right=right,
                    first_index=first_pair[pair],
                )
            )
        else:
            first_pair[pair] = index
        if rank in first_rank:
            findings.append(
                _finding(
                    "MERGE_RANK_COLLISION",
                    "merges",
                    "merge rank appears more than once",
                    index,
                    rank=rank,
                    first_index=first_rank[rank],
                )
            )
        else:
            first_rank[rank] = index

    return Assets(
        tuple(tokens),
        tuple(merges),
        tuple(findings),
        token_count=len(raw_tokens),
        merge_count=len(raw_merges),
    )


@dataclass(frozen=True)
class Fixture:
    text: str
    line: int


def load_fixtures(path: str | Path, limits: Limits) -> tuple[Fixture, ...]:
    """Read bounded JSONL text fixtures for the reference encoder protocol."""
    data = _read_bounded(path, limits.max_fixture_file_bytes, "fixtures")
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise AssetError("INPUT_MALFORMED", "fixtures are not valid UTF-8", "fixtures") from error
    fixtures: list[Fixture] = []
    for line_number, line in enumerate(io.StringIO(text), start=1):
        if not line.strip():
            continue
        if len(fixtures) >= limits.max_fixtures:
            raise AssetError(
                "INPUT_LIMIT",
                f"fixture count exceeds limit {limits.max_fixtures}",
                "fixtures",
                line_number,
            )
        try:
            record = _decode_json(line.encode("utf-8"), "fixtures")
        except AssetError as error:
            raise AssetError(
                error.code, f"invalid fixture at line {line_number}", "fixtures", line_number
            ) from error
        if not isinstance(record, dict) or set(record) != {"text"}:
            raise AssetError(
                "INPUT_MALFORMED_RECORD",
                "fixture must contain exactly text",
                "fixtures",
                line_number,
            )
        fixture_text = record["text"]
        if not isinstance(fixture_text, str):
            raise AssetError(
                "INPUT_MALFORMED_RECORD", "fixture text must be a string", "fixtures", line_number
            )
        try:
            encoded = fixture_text.encode("utf-8", errors="strict")
        except UnicodeEncodeError as error:
            raise AssetError(
                "INPUT_MALFORMED_RECORD",
                "fixture text is not valid Unicode",
                "fixtures",
                line_number,
            ) from error
        if len(encoded) > limits.max_fixture_text_bytes:
            raise AssetError(
                "INPUT_LIMIT", "fixture text exceeds byte limit", "fixtures", line_number
            )
        fixtures.append(Fixture(fixture_text, line_number))
    if not fixtures:
        raise AssetError("INPUT_MALFORMED", "fixture file contains no text records", "fixtures")
    return tuple(fixtures)
