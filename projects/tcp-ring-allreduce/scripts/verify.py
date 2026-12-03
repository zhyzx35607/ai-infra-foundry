#!/usr/bin/env python3
"""Exercise real launcher/rank processes and validate their reported outcomes."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time
from typing import Any


PROJECT = Path(__file__).resolve().parents[1]
MAX_TRANSPORT_BUFFER = 4 * 1024 * 1024


def csv_ints(value: str, name: str) -> list[int]:
    try:
        values = [int(part.strip()) for part in value.split(",")]
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"{name} must be comma-separated integers") from exc
    if not values or any(number < 0 for number in values):
        raise argparse.ArgumentTypeError(f"{name} must contain nonnegative integers")
    if name == "ranks" and any(number < 2 for number in values):
        raise argparse.ArgumentTypeError("every rank count must be at least 2")
    return values


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ranks", type=lambda text: csv_ints(text, "ranks"), default=[2, 3, 5])
    parser.add_argument("--lengths", type=lambda text: csv_ints(text, "lengths"), default=[1, 17, 100003])
    parser.add_argument("--seed", type=int, default=188)
    parser.add_argument("--inject-rank-failure", action="store_true")
    return parser.parse_args()


def launcher_args(ranks: int, length: int, seed: int, *extra: str) -> list[str]:
    return [
        "go", "run", "./cmd/launcher",
        "--ranks", str(ranks), "--length", str(length), "--seed", str(seed), *extra,
    ]


def run_process(argv: list[str], timeout_seconds: float) -> tuple[int, str, str, float]:
    started = time.monotonic()
    proc = subprocess.Popen(
        argv,
        cwd=PROJECT,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    try:
        stdout, stderr = proc.communicate(timeout=timeout_seconds)
    except subprocess.TimeoutExpired:
        # Kill the launcher and all rank children, including a `go run` wrapper.
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        stdout, stderr = proc.communicate()
        raise AssertionError(
            f"command exceeded {timeout_seconds:.1f}s: {' '.join(argv)}\n"
            f"stdout:\n{stdout}\nstderr:\n{stderr}"
        )
    return proc.returncode, stdout, stderr, time.monotonic() - started


def last_json(stdout: str) -> dict[str, Any]:
    for line in reversed(stdout.splitlines()):
        candidate = line.strip()
        if candidate.startswith("{"):
            try:
                value = json.loads(candidate)
            except json.JSONDecodeError:
                continue
            if isinstance(value, dict):
                return value
    raise AssertionError(f"launcher produced no JSON result; stdout was:\n{stdout}")


def validate_success(stdout: str, ranks: int, length: int, wall_seconds: float) -> dict[str, Any]:
    result = last_json(stdout)
    assert result.get("all_ranks_match") is True, f"rank/reference parity failed: {result}"
    per_rank = result.get("rank_results")
    assert isinstance(per_rank, list) and len(per_rank) == ranks, (
        f"expected parity evidence for {ranks} ranks, got {per_rank!r}"
    )
    rank_ids: list[int] = []
    for item in per_rank:
        assert isinstance(item, dict) and item.get("matches_reference") is True, (
            f"rank result does not match the sequential reference: {item!r}"
        )
        rank_ids.append(int(item["rank"]))
    assert sorted(rank_ids) == list(range(ranks)), f"unexpected rank result IDs: {rank_ids}"

    elapsed_ms = result.get("elapsed_ms")
    assert isinstance(elapsed_ms, (int, float)) and elapsed_ms >= 0, (
        f"missing/invalid elapsed_ms: {elapsed_ms!r}"
    )
    assert elapsed_ms <= wall_seconds * 1000 + 1000, (
        f"reported elapsed time {elapsed_ms}ms exceeds process wall time {wall_seconds:.3f}s"
    )
    transferred = result.get("transferred_bytes")
    assert isinstance(transferred, int) and transferred > 0, (
        f"missing/invalid transferred_bytes: {transferred!r}"
    )
    max_buffer = result.get("max_buffer_bytes")
    buffer_limit = result.get("buffer_limit_bytes")
    assert isinstance(max_buffer, int) and max_buffer > 0, (
        f"missing/invalid max_buffer_bytes: {max_buffer!r}"
    )
    assert isinstance(buffer_limit, int) and 0 < buffer_limit <= MAX_TRANSPORT_BUFFER, (
        f"missing or excessive configured buffer_limit_bytes: {buffer_limit!r}"
    )
    assert max_buffer <= buffer_limit, (
        f"observed transport buffer {max_buffer} exceeds configured bound {buffer_limit}"
    )
    assert max_buffer <= MAX_TRANSPORT_BUFFER, f"transport buffers are not bounded: {max_buffer}"

    # If the launcher also reports the full output length, check that it is the requested one.
    if "length" in result:
        assert result["length"] == length, f"reported length {result['length']} != {length}"
    return result


def expect_failure(argv: list[str], timeout_seconds: float, required_text: str | None = None) -> str:
    code, stdout, stderr, duration = run_process(argv, timeout_seconds)
    combined = f"{stdout}\n{stderr}"
    assert code != 0, f"expected nonzero exit, got success after {duration:.3f}s:\n{combined}"
    assert duration < timeout_seconds, f"failure took the full timeout ({duration:.3f}s)"
    if required_text is not None:
        assert re.search(required_text, combined, re.IGNORECASE), (
            f"failure did not report {required_text!r}:\n{combined}"
        )
    # A failed collective must not print a successful all-ranks result.
    for line in stdout.splitlines():
        if line.strip().startswith("{"):
            try:
                result = json.loads(line)
            except json.JSONDecodeError:
                continue
            assert result.get("all_ranks_match") is not True, (
                f"failed collective claimed success: {result}"
            )
    return combined


def main() -> int:
    args = parse_args()
    successes = 0
    for ranks in args.ranks:
        for length in args.lengths:
            code, stdout, stderr, duration = run_process(
                launcher_args(ranks, length, args.seed), timeout_seconds=30.0
            )
            assert code == 0, (
                f"ranks={ranks}, length={length} exited {code}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            )
            result = validate_success(stdout, ranks, length, duration)
            successes += 1
            print(
                f"PASS ranks={ranks} length={length} bytes={result['transferred_bytes']} "
                f"buffer={result['max_buffer_bytes']}/{result['buffer_limit_bytes']} "
                f"elapsed_ms={result['elapsed_ms']}"
            )

    print("Checking checksum rejection...")
    expect_failure(
        launcher_args(2, 17, args.seed, "--inject-corrupt-frame"),
        timeout_seconds=15.0,
        required_text=r"checksum|crc",
    )
    print("PASS corrupt frame rejected by checksum")

    if args.inject_rank_failure:
        print("Checking injected rank failure termination...")
        expect_failure(
            launcher_args(3, 17, args.seed, "--inject-rank-failure"),
            timeout_seconds=15.0,
        )
        print("PASS injected peer failure exited nonzero within 15s")

    print(f"Verified {successes} successful real-process collectives.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as exc:
        print(f"VERIFY FAILED: {exc}", file=sys.stderr)
        raise SystemExit(1)
