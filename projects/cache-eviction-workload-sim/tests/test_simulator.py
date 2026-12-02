import unittest

from cache_sim.generator import PhaseSpec, generate_trace
from cache_sim.model import TraceEvent
from cache_sim.simulator import simulate


class SimulatorTests(unittest.TestCase):
    def test_seeded_trace_is_reproducible(self):
        phases = [PhaseSpec("skew", 100, "zipf", key_space=12)]
        self.assertEqual(generate_trace(41, phases), generate_trace(41, phases))

    def test_expiry_capacity_and_oversize_bypass(self):
        trace = [
            TraceEvent(0, 1, "a", 4, expires_at=3),
            TraceEvent(1, 2, "a", 4, expires_at=3),
            TraceEvent(2, 3, "a", 4, expires_at=10),
            TraceEvent(3, 4, "b", 5),
            TraceEvent(4, 5, "large", 9),
        ]
        result = simulate(trace, capacity_bytes=8, policy_name="lru")
        metrics = result["metrics"]
        self.assertEqual((metrics["hits"], metrics["expirations"]), (1, 1))
        self.assertEqual(metrics["admission_bypasses"], 1)
        self.assertEqual((metrics["evictions"], metrics["bytes_evicted"]), (1, 4))
        self.assertLessEqual(metrics["peak_occupancy_bytes"], 8)
        self.assertEqual(metrics["occupancy_sum"], 22)

    def test_lfu_resists_a_one_pass_scan_after_frequency_warmup(self):
        trace = []
        keys = ["a", "b", "c"] * 3 + [f"scan-{index}" for index in range(8)] + ["a", "b", "c"]
        for request_id, key in enumerate(keys):
            trace.append(TraceEvent(request_id, request_id, key, 1))
        results = {
            policy: simulate(trace, capacity_bytes=3, policy_name=policy)["metrics"]["hits"]
            for policy in ("lru", "lfu", "slru")
        }
        self.assertGreater(results["lfu"], results["lru"])
        self.assertEqual(results["lfu"], 8)

    def test_slru_preserves_reused_entries_across_a_scan(self):
        keys = ["a", "b", "a", "b"]
        events = [
            TraceEvent(index, index, key, 1, phase="warmup")
            for index, key in enumerate(keys)
        ]
        scan_start = len(events)
        events.extend(
            TraceEvent(scan_start + index, scan_start + index, f"scan-{index}", 1, phase="scan")
            for index in range(8)
        )
        offset = len(events)
        events.extend(
            TraceEvent(offset + index, offset + index, key, 1, phase="return")
            for index, key in enumerate(("a", "b"))
        )
        results = {
            policy: simulate(events, capacity_bytes=4, policy_name=policy)
            for policy in ("lru", "slru")
        }
        self.assertEqual(results["slru"]["phases"]["return"]["hits"], 2)
        self.assertEqual(results["lru"]["phases"]["return"]["hits"], 0)


if __name__ == "__main__":
    unittest.main()
