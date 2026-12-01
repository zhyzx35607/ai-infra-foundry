#!/usr/bin/env python3
"""Run deterministic size sweeps and assert calibration storage stays bounded."""
import json
import subprocess
import sys
import time

binary = sys.argv[1] if len(sys.argv) > 1 else "target/release/quant-calibration-lab"
capacity = 8192
for size in (100_000, 1_000_000, 5_000_000):
    started = time.perf_counter()
    output = subprocess.check_output([binary, "--generate", str(size), "--seed", "42", "--distribution", "outlier", "--capacity", str(capacity)], text=True)
    elapsed = time.perf_counter() - started
    report = json.loads(output)
    assert report["retained_samples"] <= capacity
    assert report["observations"] == size
    assert report["calibration_memory_bytes"] <= capacity * 8 + report["histogram_bins"] * 8
    print(json.dumps({"observations": size, "retained_samples": report["retained_samples"], "calibration_memory_bytes": report["calibration_memory_bytes"], "elapsed_seconds": round(elapsed, 3)}, sort_keys=True))
