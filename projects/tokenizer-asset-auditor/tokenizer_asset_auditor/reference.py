"""Bounded JSONL adapter for optional external reference-encoder checks."""

from __future__ import annotations

import io
import json
import os
import selectors
import shlex
import subprocess
import time
from collections import defaultdict
from typing import Any

from .reader import UINT32_MAX, AssetError, Assets, Fixture, Limits


def _object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    value: dict[str, Any] = {}
    for key, item in pairs:
        if key in value:
            raise ValueError("duplicate JSON key")
        value[key] = item
    return value


def _uint32(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= UINT32_MAX


def _encoder_command(command: str) -> list[str]:
    try:
        result = shlex.split(command)
    except ValueError as error:
        raise AssetError(
            "REFERENCE_PROTOCOL_ERROR", "invalid reference encoder command", "reference-encoder"
        ) from error
    if not result:
        raise AssetError(
            "REFERENCE_PROTOCOL_ERROR", "reference encoder command is empty", "reference-encoder"
        )
    return result


def _run_encoder(command: list[str], request: bytes, limits: Limits) -> bytes:
    try:
        process = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            close_fds=True,
            bufsize=0,
        )
    except OSError as error:
        raise AssetError(
            "REFERENCE_PROTOCOL_ERROR", "cannot start reference encoder", "reference-encoder"
        ) from error

    assert process.stdin is not None
    assert process.stdout is not None
    selector = selectors.DefaultSelector()
    input_stream, output_stream = process.stdin, process.stdout
    output = bytearray()
    input_offset = 0
    deadline = time.monotonic() + limits.reference_timeout_seconds

    try:
        os.set_blocking(input_stream.fileno(), False)
        os.set_blocking(output_stream.fileno(), False)
        selector.register(input_stream, selectors.EVENT_WRITE, "stdin")
        selector.register(output_stream, selectors.EVENT_READ, "stdout")
        while selector.get_map():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AssetError(
                    "REFERENCE_PROTOCOL_ERROR", "reference encoder timed out", "reference-encoder"
                )
            events = selector.select(remaining)
            if not events:
                raise AssetError(
                    "REFERENCE_PROTOCOL_ERROR", "reference encoder timed out", "reference-encoder"
                )
            for key, _ in events:
                if key.data == "stdin":
                    if input_offset == len(request):
                        selector.unregister(input_stream)
                        input_stream.close()
                        continue
                    try:
                        input_offset += os.write(
                            input_stream.fileno(), request[input_offset : input_offset + 65536]
                        )
                    except BlockingIOError:
                        continue
                    except BrokenPipeError:
                        selector.unregister(input_stream)
                        input_stream.close()
                else:
                    remaining_output = limits.max_reference_output_bytes + 1 - len(output)
                    try:
                        chunk = os.read(output_stream.fileno(), min(65536, remaining_output))
                    except BlockingIOError:
                        continue
                    if not chunk:
                        selector.unregister(output_stream)
                        output_stream.close()
                    else:
                        output.extend(chunk)
                        if len(output) > limits.max_reference_output_bytes:
                            raise AssetError(
                                "INPUT_LIMIT",
                                "reference encoder output exceeds byte limit",
                                "reference-output",
                            )

        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR", "reference encoder timed out", "reference-encoder"
            )
        try:
            exit_code = process.wait(timeout=remaining)
        except subprocess.TimeoutExpired as error:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR", "reference encoder timed out", "reference-encoder"
            ) from error
        if exit_code != 0:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR",
                f"reference encoder exited with status {exit_code}",
                "reference-encoder",
            )
        return bytes(output)
    except AssetError:
        raise
    except OSError as error:
        raise AssetError(
            "REFERENCE_PROTOCOL_ERROR", "reference encoder I/O failed", "reference-encoder"
        ) from error
    finally:
        selector.close()
        if process.poll() is None:
            try:
                process.kill()
            except ProcessLookupError:
                pass
            process.wait()
        input_stream.close()
        output_stream.close()


def _parse_responses(output: bytes, fixture_count: int) -> list[list[int]]:
    stream = io.BytesIO(output)
    responses: list[list[int]] = []
    for line_number in range(1, fixture_count + 1):
        line = stream.readline()
        if not line:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR",
                "reference encoder emitted too few responses",
                "reference-output",
            )
        try:
            record = json.loads(line.decode("utf-8"), object_pairs_hook=_object_pairs)
        except (UnicodeDecodeError, json.JSONDecodeError, ValueError, RecursionError) as error:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR",
                f"invalid reference response at line {line_number}",
                "reference-output",
                line_number,
            ) from error
        if not isinstance(record, dict) or set(record) != {"ids"}:
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR",
                f"reference response at line {line_number} must contain only ids",
                "reference-output",
                line_number,
            )
        ids = record["ids"]
        if not isinstance(ids, list) or any(not _uint32(token_id) for token_id in ids):
            raise AssetError(
                "REFERENCE_PROTOCOL_ERROR",
                f"reference IDs at line {line_number} must be uint32 values",
                "reference-output",
                line_number,
            )
        responses.append(ids)
    if stream.read(1):
        raise AssetError(
            "REFERENCE_PROTOCOL_ERROR",
            "reference encoder emitted extra responses",
            "reference-output",
        )
    return responses


def _token_difference(expected: str, token: str, offset: int) -> int:
    segment = expected[offset : offset + len(token)]
    for relative, (expected_char, token_char) in enumerate(zip(segment, token)):
        if expected_char != token_char:
            return offset + relative
    if len(segment) != len(token):
        return offset + min(len(segment), len(token))
    return -1


def round_trip_findings(
    assets: Assets, fixtures: tuple[Fixture, ...], command: str, limits: Limits
) -> list[dict[str, Any]]:
    """Encode fixtures with a supplied process and decode returned IDs via the vocab."""
    arguments = _encoder_command(command)
    requests = [
        json.dumps({"text": fixture.text}, ensure_ascii=False, separators=(",", ":"))
        for fixture in fixtures
    ]
    request = ("\n".join(requests) + "\n").encode("utf-8")
    output = _run_encoder(arguments, request, limits)
    responses = _parse_responses(output, len(fixtures))

    by_id: dict[int, set[str]] = defaultdict(set)
    for token in assets.tokens:
        by_id[token.token_id].add(token.text)

    findings: list[dict[str, Any]] = []
    for fixture, ids in zip(fixtures, responses):
        decoded_length = 0
        first_difference: int | None = None
        complete = True
        for position, token_id in enumerate(ids):
            choices = by_id.get(token_id)
            if not choices:
                findings.append(
                    {
                        "code": "REFERENCE_ID_UNKNOWN",
                        "severity": "error",
                        "asset": "reference-output",
                        "index": fixture.line,
                        "position": position,
                        "token_id": token_id,
                        "message": "reference encoder returned an ID absent from vocabulary",
                    }
                )
                complete = False
            elif len(choices) > 1:
                findings.append(
                    {
                        "code": "REFERENCE_ID_AMBIGUOUS",
                        "severity": "error",
                        "asset": "reference-output",
                        "index": fixture.line,
                        "position": position,
                        "token_id": token_id,
                        "message": "reference ID maps to multiple vocabulary strings",
                    }
                )
                complete = False
            else:
                token_text = next(iter(choices))
                if first_difference is None:
                    difference = _token_difference(fixture.text, token_text, decoded_length)
                    if difference >= 0:
                        first_difference = difference
                decoded_length += len(token_text)
        if complete and (first_difference is not None or decoded_length != len(fixture.text)):
            if first_difference is None:
                first_difference = min(decoded_length, len(fixture.text))
            findings.append(
                {
                    "code": "ROUND_TRIP_MISMATCH",
                    "severity": "error",
                    "asset": "reference-output",
                    "index": fixture.line,
                    "first_difference": first_difference,
                    "expected_codepoints": len(fixture.text),
                    "decoded_codepoints": decoded_length,
                    "message": "vocabulary decoding did not reproduce fixture text",
                }
            )
    return findings
