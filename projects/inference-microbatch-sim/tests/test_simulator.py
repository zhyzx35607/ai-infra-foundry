"""High-signal integration checks for deterministic reports and queue accounting."""

import json
import subprocess
import sys
from pathlib import Path

from inference_microbatch_sim.engine import run_simulation

ROOT = Path(__file__).resolve().parents[1]


def test_fixture_replay_is_byte_identical(tmp_path):
    input_path = ROOT / "fixtures" / "reference.jsonl"
    reports = []
    for index in range(2):
        output_path = tmp_path / f"report-{index}.json"
        subprocess.run(
            [sys.executable, "-m", "inference_microbatch_sim.cli", "replay", str(input_path),
             "--output", str(output_path)], cwd=ROOT, check=True,
        )
        reports.append(output_path.read_bytes())
    assert reports[0] == reports[1]


def test_reference_workload_accounting_and_deadline_misses():
    scenario = json.loads((ROOT / "fixtures" / "reference.jsonl").read_text())
    report = run_simulation(scenario["requests"], scenario["cancellations"], scenario["policy"],
                            scenario["service"], scenario["duration"])
    counts = report["accounting"]
    assert counts["submitted"] == 4
    assert counts["completed"] + counts["cancelled"] + counts["unserved"] == 4
    assert counts["cancelled"] == 1
    assert counts["completed"] == 3
    assert counts["deadline_missed"] == 1
    assert report["latency"]["count"] == counts["completed"]
    assert report["batch_sizes"]["count"] == report["batches"]
    late = [row["id"] for row in report["requests"] if row["deadline_missed"]]
    assert late == ["r2"]


def test_policy_sweep_reports_accounting_invariants():
    requests = [{"id": f"q{i}", "arrival": float(i % 5), "deadline": 100.0}
                for i in range(25)]
    service = {"base_time": 1.0, "per_item_time": 0.25}
    for policy in ({"mode": "fixed_window", "window": 2.0, "max_batch": 4},
                   {"mode": "maximum_wait", "max_wait": 2.0, "max_batch": 4},
                   {"mode": "size_triggered", "max_batch": 4, "max_wait": 3.0}):
        report = run_simulation(requests, [], policy, service, 40.0)
        accounting = report["accounting"]
        assert accounting["submitted"] == accounting["completed"] + accounting["cancelled"] + accounting["unserved"]
        assert report["batch_sizes"]["count"] == report["batches"]
        assert report["utilization"] >= 0


def test_seeded_generator_is_reproducible_with_absolute_deadlines():
    from inference_microbatch_sim.cli import generate_scenario

    first = generate_scenario(seed=41, count=20, arrival_rate=5.0)
    second = generate_scenario(seed=41, count=20, arrival_rate=5.0)
    assert first == second
    assert all(row["deadline"] >= row["arrival"] for row in first["requests"])
