#!/usr/bin/env python3
"""Compare transfer-aware greedy planning with a compute-only CPU baseline.

Example (from repository root):
  python3 projects/onnx-partitioner/benches/compare_strategies.py

The planner's total objective includes transfers. The CPU baseline sums declared
CPU operator costs only, so it is a useful compute-only reference but not a
like-for-like total-objective competitor. Elapsed time is informational.
Identical CLI invocations must emit byte-identical plans.
"""

import argparse
import json
import statistics
import subprocess
import time
from pathlib import Path


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parent
FIXTURES = PROJECT / "fixtures"


def plan_command(args, fixture):
    return [*args.command, "plan", "--input", str(fixture)]


def extract_cost(document):
    for key in ("total_cost", "cost", "objective_cost"):
        if key in document and isinstance(document[key], (int, float)):
            return document[key]
    raise ValueError("plan JSON has no numeric total_cost/cost/objective_cost field")


def run_once(command):
    start = time.perf_counter()
    result = subprocess.run(command, check=True, capture_output=True)
    elapsed = time.perf_counter() - start
    return result.stdout, elapsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--command",
        nargs="+",
        default=["cargo", "run", "--quiet", "--manifest-path", str(PROJECT / "Cargo.toml"), "--"],
        help="planner executable and fixed arguments (default: cargo run for this crate)",
    )
    parser.add_argument("--repetitions", type=int, default=3)
    args = parser.parse_args()
    if args.repetitions < 1:
        parser.error("--repetitions must be positive")
    print("fixture,method,cost,median_seconds")
    for fixture in sorted(FIXTURES.glob("*.json")):
        outputs = []
        durations = []
        for _ in range(args.repetitions):
            output, elapsed = run_once(plan_command(args, fixture))
            outputs.append(output)
            durations.append(elapsed)
        if any(output != outputs[0] for output in outputs[1:]):
            raise RuntimeError(f"nondeterministic plan for {fixture.name} / greedy")
        plan = json.loads(outputs[0])
        planned_cost = extract_cost(plan)
        print(f"{fixture.name},greedy_total,{planned_cost},{statistics.median(durations):.6f}")

        graph = json.loads(fixture.read_text(encoding="utf-8"))
        cpu = next((provider for provider in graph["providers"] if provider["name"] == "cpu"), None)
        if cpu is None:
            raise ValueError(f"fixture {fixture.name} has no CPU provider for baseline")
        baseline = sum(cpu["op_costs"][node["op"]] for node in graph["nodes"])
        if sum(node["memory_bytes"] for node in graph["nodes"]) > cpu["memory_budget_bytes"]:
            raise ValueError(f"fixture {fixture.name} CPU-only baseline exceeds memory budget")
        print(f"{fixture.name},cpu_compute_only,{baseline},")


if __name__ == "__main__":
    main()
