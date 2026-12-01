import importlib.util
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("planner", ROOT / "planner.py")
planner = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = planner
SPEC.loader.exec_module(planner)


class PlannerTests(unittest.TestCase):
    def setUp(self):
        self.workload = json.loads((ROOT / "fixtures" / "synthetic.json").read_text())

    def test_replay_is_deterministic_and_allocation_stays_within_capacity(self):
        first = planner.simulate(self.workload, "first_fit_lru")
        second = planner.simulate(self.workload, "first_fit_lru")
        self.assertEqual(first, second)
        self.assertLessEqual(first["peak_utilization"], 1.0)
        self.assertEqual(first["rejected"], sum(first["failures"].values()))

    def test_policy_metrics_are_finite_and_use_same_arrivals(self):
        first = planner.simulate(self.workload, "first_fit_lru")
        best = planner.simulate(self.workload, "best_fit_priority")
        self.assertEqual(first["requests"], best["requests"])
        for result in (first, best):
            for key in ("peak_utilization", "mean_fragmentation", "recomputation_ms", "mean_latency_ms"):
                self.assertTrue(0 <= result[key] < float("inf"))

    def test_overcommit_is_rejected_without_pool_overflow(self):
        tiny = {**self.workload, "pools": [{"id": "only", "blocks": 2, "pinned_blocks": 1}],
                "trace": [{"at": 0, "id": "too-big", "model": "small", "prompt_tokens": 24,
                           "output_tokens": 0, "priority": 0}]}
        result = planner.simulate(tiny, "first_fit_lru")
        self.assertEqual(result["rejected"], 1)
        self.assertEqual(result["failures"], {"capacity": 1})
        self.assertEqual(result["allocated_blocks"], 0)

    def test_growth_pressure_preempts_and_charges_recomputation(self):
        pressure = {
            "pools": [{"id": "gpu", "blocks": 3}],
            "models": {"m": {"block_tokens": 2}},
            "latency_budget_ms": 1,
            "growth_ms_per_token": 1,
            "recompute_ms_per_token": 1,
            "trace": [
                {"at": 0, "id": "low", "model": "m", "prompt_tokens": 2,
                 "output_tokens": 6, "priority": 1},
                {"at": 1, "id": "high", "model": "m", "prompt_tokens": 2,
                 "output_tokens": 4, "priority": 9},
            ],
        }
        result = planner.simulate(pressure, "best_fit_priority")
        self.assertEqual(result["preemptions"], 1)
        self.assertGreater(result["recomputed_tokens"], 0)
        self.assertEqual(result["recomputation_ms"], result["recomputed_tokens"])
        self.assertGreaterEqual(result["latency_violations"], 1)
        self.assertLessEqual(result["allocated_blocks"], result["capacity_blocks"])


if __name__ == "__main__":
    unittest.main()
