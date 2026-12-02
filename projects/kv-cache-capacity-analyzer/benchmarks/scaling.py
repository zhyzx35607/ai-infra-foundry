#!/usr/bin/env python3
"""Measure deterministic analyzer runtime as request count grows.

Usage: python3 benchmarks/scaling.py [--counts 100,500,1000]
The benchmark uses a fixed seed and a temporary Cargo target directory so it
does not leave build artifacts in the project tree.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import subprocess
import tempfile
import time
from pathlib import Path


PROJECT = Path(__file__).resolve().parents[1]
SEED = 277


def scenario(count: int) -> dict[str, object]:
    rng = random.Random(SEED)
    requests = []
    for index in range(count):
        prompt = rng.randint(64, 2048)
        requests.append(
            {
                "id": f"request-{index:06d}",
                "prompt_tokens": prompt,
                "generation_tokens": rng.randint(16, 512),
                "shared_prefix_id": f"tenant-{index % 16}",
                "shared_prefix_tokens": 64,
            }
        )
    return {
        "schema_version": 1,
        "model": {
            "name": "benchmark-decoder",
            "layers": 32,
            "kv_heads": 8,
            "head_dim": 128,
            "precision_bytes": 2,
        },
        "workload": {
            "requests": requests,
            "total_memory_bytes": 80 * 1024**3,
            "reserved_bytes": 2 * 1024**3,
            "reserved_percent_bps": 500,
            "policy": {"block_tokens": 16},
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--counts", default="100,500,1000,5000")
    args = parser.parse_args()
    try:
        counts = [int(part) for part in args.counts.split(",")]
    except ValueError as error:
        parser.error(f"invalid --counts: {error}")
    if not counts or any(count <= 0 for count in counts):
        parser.error("request counts must be positive integers")

    with tempfile.TemporaryDirectory(prefix="kv-cache-bench-") as temporary:
        temp = Path(temporary)
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(temp / "target")
        subprocess.run(
            ["cargo", "build", "--release", "--manifest-path", str(PROJECT / "Cargo.toml")],
            check=True,
            env=env,
        )
        executable = temp / "target" / "release" / "kv-cache-capacity-analyzer"
        print(f"seed={SEED}; timings include one analyzer process per workload")
        print("requests\tseconds\toutput_bytes")
        for count in counts:
            workload_path = temp / f"scenario-{count}.json"
            workload_path.write_text(json.dumps(scenario(count), separators=(",", ":")))
            start = time.perf_counter()
            result = subprocess.run(
                [str(executable), str(workload_path)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            if result.returncode != 0:
                message = result.stderr.decode("utf-8", errors="replace").strip()
                raise RuntimeError(
                    f"analyzer failed for {count} requests (exit {result.returncode}): {message}"
                )
            elapsed = time.perf_counter() - start
            print(f"{count}\t{elapsed:.6f}\t{len(result.stdout)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
