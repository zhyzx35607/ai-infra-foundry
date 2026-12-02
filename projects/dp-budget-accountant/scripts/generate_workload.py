#!/usr/bin/env python3
"""Emit a deterministic synthetic schedule with the requested release count."""
import json
import sys

count = int(sys.argv[1]) if len(sys.argv) == 2 else 0
if not 1 <= count <= 10_000:
    raise SystemExit("release count must be in 1..=10000")
schedule = {
    "target_delta": 1e-6,
    "target_epsilon": 100.0,
    "releases": [
        {"id": f"synthetic_{i:05}", "count": 1, "adjacency": "add_remove",
         "mechanism": {"type": "gaussian", "sigma": 20.0, "sampling_rate": 0.1}}
        for i in range(count)
    ],
}
json.dump(schedule, sys.stdout, separators=(",", ":"))
sys.stdout.write("\n")
