#!/usr/bin/env python3
"""Generate a repeatable large JSONL workload, run the CLI, and check lookups."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import time


def make_document(rows: int) -> dict:
    return {
        "metadata": {"version": 1, "source": "deterministic-fixture"},
        "records": [
            {
                "id": i,
                "label": f"item-{i:08d}",
                "active": i % 2 == 0,
                "values": [i, i + 1, i + 2],
            }
            for i in range(rows)
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--rows", type=int, default=100_000)
    parser.add_argument("--queries", type=int, default=8)
    parser.add_argument("--max-bytes", type=int, default=64 * 1024 * 1024)
    args = parser.parse_args()
    if args.rows < 1 or args.queries < 1:
        parser.error("--rows and --queries must be positive")

    doc = make_document(args.rows)
    query_indices = sorted({(i * (args.rows - 1)) // max(args.queries - 1, 1) for i in range(args.queries)})
    row = {
        "json": json.dumps(doc, separators=(",", ":"), ensure_ascii=False),
        "queries": [
            {"path": ["records", i, "label"]} for i in query_indices
        ],
    }
    payload = (json.dumps(row, separators=(",", ":"), ensure_ascii=False) + "\n").encode()
    if len(payload) > args.max_bytes:
        print(f"fixture is {len(payload)} bytes, exceeding --max-bytes={args.max_bytes}", file=sys.stderr)
        return 2

    project = Path(__file__).resolve().parents[1]
    manifest = str(project / "Cargo.toml")
    build = subprocess.run(["cargo", "build", "--quiet", "--release", "--manifest-path", manifest])
    if build.returncode:
        return build.returncode
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", manifest],
        check=True, stdout=subprocess.PIPE, text=True,
    )
    target_directory = json.loads(metadata.stdout)["target_directory"]
    executable = f"{target_directory}/release/json-token-index"
    command = [executable, "--max-bytes", str(args.max_bytes)]
    start = time.perf_counter()
    result = subprocess.run(command, input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    elapsed = time.perf_counter() - start
    if result.returncode:
        sys.stderr.buffer.write(result.stderr)
        return result.returncode
    try:
        output = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        print(f"CLI did not return one JSON result: {error}", file=sys.stderr)
        return 1

    reference = json.loads(row["json"])
    expected = [reference["records"][i]["label"] for i in query_indices]
    actual = [query.get("value") for query in output.get("queries", [])]
    if output.get("ok") is not True or actual != expected:
        print(f"query mismatch: expected {expected!r}, got {actual!r}; output={output!r}", file=sys.stderr)
        return 1

    token_count = output.get("token_count")
    retained_bytes = output.get("retained_token_bytes")
    if not isinstance(token_count, int) or not isinstance(retained_bytes, int):
        print("CLI result must include integer token_count and retained_token_bytes", file=sys.stderr)
        return 1

    bounded = subprocess.run(
        [executable, "--max-bytes", "1"], input=payload,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    try:
        bounded_result = json.loads(bounded.stdout)
    except json.JSONDecodeError as error:
        print(f"bounded CLI result is not JSON: {error}", file=sys.stderr)
        return 1
    if bounded_result.get("ok") is not False or "input byte limit exceeded" not in bounded_result.get("error", ""):
        print(f"configured byte bound was not enforced: {bounded_result!r}", file=sys.stderr)
        return 1
    print(json.dumps({
        "ok": True,
        "input_bytes": len(payload),
        "elapsed_seconds": round(elapsed, 6),
        "throughput_bytes_per_second": round(len(payload) / elapsed),
        "token_count": token_count,
        "peak_retained_token_metadata_bytes": retained_bytes,
        "query_results": actual,
    }, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
