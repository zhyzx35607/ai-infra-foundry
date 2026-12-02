"""Bounded reader for the tokenizer vocabulary interchange format."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Limits:
    max_file_bytes: int = 16 * 1024 * 1024
    max_tokens: int = 1_000_000
    max_merges: int = 1_000_000
    max_token_bytes: int = 16_384


class VocabularyError(ValueError):
    """Raised when input is malformed or exceeds configured bounds."""


def _object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise VocabularyError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def load_vocabulary(path: str | Path, limits: Limits | None = None) -> dict[str, Any]:
    """Read and validate one bounded UTF-8 JSON vocabulary document."""
    bounds = limits or Limits()
    source = Path(path)
    try:
        size = source.stat().st_size
        if size > bounds.max_file_bytes:
            raise VocabularyError(f"file exceeds {bounds.max_file_bytes} bytes")
        data = source.read_bytes()
    except OSError as error:
        raise VocabularyError(f"cannot read {source}: {error.strerror or error}") from error
    if len(data) > bounds.max_file_bytes:
        raise VocabularyError(f"file exceeds {bounds.max_file_bytes} bytes")
    try:
        document = json.loads(data.decode("utf-8"), object_pairs_hook=_object_pairs)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise VocabularyError(f"invalid UTF-8 JSON: {error}") from error
    if not isinstance(document, dict):
        raise VocabularyError("document must be a JSON object")
    if document.get("format_version") != 1:
        raise VocabularyError("format_version must be 1")

    tokens = document.get("tokens")
    merges = document.get("merges", [])
    if not isinstance(tokens, list) or not isinstance(merges, list):
        raise VocabularyError("tokens and merges must be arrays")
    if len(tokens) > bounds.max_tokens:
        raise VocabularyError(f"token count exceeds limit {bounds.max_tokens}")
    if len(merges) > bounds.max_merges:
        raise VocabularyError(f"merge count exceeds limit {bounds.max_merges}")

    token_ids: set[int] = set()
    token_strings: set[str] = set()
    for index, token in enumerate(tokens):
        if not isinstance(token, dict) or set(token) != {"token", "id"}:
            raise VocabularyError(f"tokens[{index}] must contain exactly token and id")
        value, token_id = token["token"], token["id"]
        if not isinstance(value, str) or not value:
            raise VocabularyError(f"tokens[{index}].token must be a non-empty string")
        if len(value.encode("utf-8")) > bounds.max_token_bytes:
            raise VocabularyError(f"tokens[{index}].token exceeds {bounds.max_token_bytes} bytes")
        if isinstance(token_id, bool) or not isinstance(token_id, int) or token_id < 0:
            raise VocabularyError(f"tokens[{index}].id must be a non-negative integer")
        if value in token_strings or token_id in token_ids:
            raise VocabularyError(f"duplicate token string or ID at tokens[{index}]")
        token_strings.add(value)
        token_ids.add(token_id)

    ranks: set[int] = set()
    pairs: set[tuple[str, str]] = set()
    for index, merge in enumerate(merges):
        if not isinstance(merge, dict) or set(merge) != {"left", "right", "rank"}:
            raise VocabularyError(f"merges[{index}] must contain exactly left, right, and rank")
        left, right, rank = merge["left"], merge["right"], merge["rank"]
        if not isinstance(left, str) or not left or not isinstance(right, str) or not right:
            raise VocabularyError(f"merges[{index}] left and right must be non-empty strings")
        if isinstance(rank, bool) or not isinstance(rank, int) or rank < 0:
            raise VocabularyError(f"merges[{index}].rank must be a non-negative integer")
        pair = (left, right)
        if pair in pairs or rank in ranks:
            raise VocabularyError(f"duplicate merge pair or rank at merges[{index}]")
        pairs.add(pair)
        ranks.add(rank)

    normalization = document.get("normalization")
    if normalization is not None:
        if not isinstance(normalization, dict):
            raise VocabularyError("normalization must be a JSON object")
        unicode_form = normalization.get("unicode_form")
        if unicode_form is not None and unicode_form not in {"NFC", "NFD", "NFKC", "NFKD", "none"}:
            raise VocabularyError("normalization.unicode_form is unsupported")
        for flag in ("lowercase", "strip_accents"):
            value = normalization.get(flag)
            if value is not None and not isinstance(value, bool):
                raise VocabularyError(f"normalization.{flag} must be boolean")
    special_tokens = document.get("special_tokens")
    if special_tokens is not None:
        if not isinstance(special_tokens, dict):
            raise VocabularyError("special_tokens must be an object")
        by_token = {token["token"]: token["id"] for token in tokens}
        for name, entry in special_tokens.items():
            if not isinstance(name, str) or not isinstance(entry, dict) or set(entry) != {"token", "id"}:
                raise VocabularyError("special_tokens entries must contain token and id")
            if not isinstance(entry["token"], str) or isinstance(entry["id"], bool) or not isinstance(entry["id"], int):
                raise VocabularyError(f"special_tokens.{name} must contain a string token and integer id")
            if by_token.get(entry["token"]) != entry["id"]:
                raise VocabularyError(f"special_tokens.{name} disagrees with vocabulary")

    return document
