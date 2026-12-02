import unittest

from specdecode import Distribution, SimulationConfig, simulate


class SimulatorTests(unittest.TestCase):
    def test_identical_distribution_accepts_every_proposal(self):
        distribution = Distribution((0.7, 0.3))
        result = simulate(
            distribution, distribution,
            SimulationConfig(draft_length=3, rounds=50, seed=7)
        )
        self.assertEqual(result.acceptance_rate, 1.0)
        self.assertEqual(result.corrected, 0)
        self.assertEqual(result.output_tokens, 200)

    def test_disjoint_support_rejects_every_proposal_and_corrects(self):
        target = Distribution((1.0, 0.0))
        draft = Distribution((0.0, 1.0))
        result = simulate(target, draft, SimulationConfig(draft_length=5, rounds=100, seed=9))
        self.assertEqual(result.acceptance_rate, 0.0)
        self.assertEqual(result.corrected, 100)
        self.assertEqual(result.output_tokens, 100)

    def test_seeded_runs_are_identical(self):
        target = Distribution.peaked(8, 0.7)
        draft = Distribution.peaked(8, 0.45)
        config = SimulationConfig(draft_length=6, rounds=1000, seed=42)
        self.assertEqual(simulate(target, draft, config), simulate(target, draft, config))

    def test_costs_can_make_speculation_slower_than_baseline(self):
        distribution = Distribution.uniform(4)
        result = simulate(
            distribution, distribution,
            SimulationConfig(draft_length=4, rounds=20, draft_cost=2.0)
        )
        self.assertLess(result.speedup, 1.0)


if __name__ == "__main__":
    unittest.main()
