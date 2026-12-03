import json
import math
import random
import subprocess
import sys
import unittest
from io import BytesIO, StringIO
from pathlib import Path

from speculative_decoding_runtime import (
    ControllerConfig,
    DraftLengthController,
    ProtocolError,
    decode_record,
    residual_log_weights,
)
from speculative_decoding_runtime.cli import MAX_LINE_BYTES, process_stream
from speculative_decoding_runtime.runtime import _XorShift64Star, _normalized_log_probs


PROJECT_ROOT = Path(__file__).resolve().parents[1]


def log_probs(probabilities):
    return [math.log(value) if value else None for value in probabilities]


class RuntimeTests(unittest.TestCase):
    def test_seeded_golden_vectors(self):
        rejected = {
            "vocab_size": 4,
            "eos_token": 3,
            "seed": 2,
            "draft": [{"token": 0, "log_probs": log_probs([0.3, 0.4, 0.3, 0.0])}],
            "verifier": [log_probs([0.1, 0.2, 0.4, 0.3])],
        }
        accepted_with_bonus = {
            "vocab_size": 3,
            "eos_token": 2,
            "seed": 42,
            "draft": [{"token": 0, "log_probs": log_probs([0.5, 0.5, 0.0])}],
            "verifier": [log_probs([0.5, 0.5, 0.0]), log_probs([0.25, 0.25, 0.5])],
        }
        self.assertEqual(decode_record(rejected)["tokens"], [3])
        self.assertEqual(decode_record(accepted_with_bonus)["tokens"], [0, 2])
        cli_result = subprocess.run(
            [sys.executable, "-m", "speculative_decoding_runtime.cli"],
            input=(json.dumps(accepted_with_bonus) + "\n").encode(),
            capture_output=True,
            cwd=PROJECT_ROOT,
            check=False,
        )
        self.assertEqual(cli_result.returncode, 0, cli_result.stderr.decode())
        self.assertEqual(json.loads(cli_result.stdout), decode_record(accepted_with_bonus))

    def test_rejection_stops_at_first_mismatch_and_preserves_prefix(self):
        record = {
            "vocab_size": 3,
            "eos_token": 2,
            "seed": 1,
            "draft": [
                {"token": 0, "log_probs": log_probs([0.5, 0.5, 0.0])},
                {"token": 1, "log_probs": log_probs([0.1, 0.8, 0.1])},
                {"token": 0, "log_probs": log_probs([0.8, 0.1, 0.1])},
            ],
            "verifier": [
                log_probs([0.5, 0.5, 0.0]),
                log_probs([0.4, 0.2, 0.4]),
                log_probs([0.8, 0.1, 0.1]),
            ],
        }
        first = decode_record(record)
        self.assertEqual(first["accepted_length"], 1)
        self.assertEqual(first["rejection_position"], 1)
        self.assertTrue(first["fallback_used"])
        self.assertEqual(first["tokens"][0], 0)
        self.assertEqual(len(first["tokens"]), 2)
        self.assertEqual(first, decode_record(record))

    def test_eos_stops_accepted_prefix_and_suppresses_bonus(self):
        record = {
            "vocab_size": 3,
            "eos_token": 2,
            "seed": 9,
            "draft": [
                {"token": 0, "log_probs": log_probs([0.5, 0.5, 0.0])},
                {"token": 2, "log_probs": log_probs([0.1, 0.1, 0.8])},
            ],
            "verifier": [
                log_probs([0.5, 0.5, 0.0]),
                log_probs([0.1, 0.1, 0.8]),
                log_probs([0.0, 0.0, 1.0]),
            ],
        }
        result = decode_record(record)
        self.assertEqual(result["tokens"], [0, 2])
        self.assertEqual(result["accepted_length"], 2)
        self.assertTrue(result["stopped_on_eos"])
        self.assertIsNone(result["bonus_token"])

    def test_rejection_residual_conserves_probability_for_random_distributions(self):
        generator = random.Random(1138)
        for _ in range(300):
            draft = [generator.random() for _ in range(9)]
            verifier = [generator.random() for _ in range(9)]
            draft = [value / sum(draft) for value in draft]
            verifier = [value / sum(verifier) for value in verifier]
            draft_logs = _normalized_log_probs(log_probs(draft), len(draft), "draft")
            verifier_logs = _normalized_log_probs(log_probs(verifier), len(verifier), "verifier")
            residual_logs = residual_log_weights(verifier_logs, draft_logs)
            residual = [0.0 if value == -math.inf else math.exp(value) for value in residual_logs]
            accepted_mass = [min(p, q) for p, q in zip(verifier, draft)]
            self.assertAlmostEqual(sum(residual), sum(max(p - q, 0.0) for p, q in zip(verifier, draft)), places=12)
            self.assertAlmostEqual(sum(residual) + sum(accepted_mass), 1.0, places=12)

    def test_protocol_rejects_bad_vocabulary_and_draft_bounds(self):
        base = {
            "vocab_size": 2,
            "eos_token": 1,
            "seed": 0,
            "draft": [{"token": 0, "log_probs": log_probs([0.5, 0.5])}],
            "verifier": [log_probs([0.5, 0.5])],
        }
        invalid = dict(base, vocab_size=65_537)
        with self.assertRaises(ProtocolError):
            decode_record(invalid)
        invalid = dict(base, draft=[{"token": 0, "log_probs": [2**1024, -1.0]}])
        with self.assertRaises(ProtocolError):
            decode_record(invalid)
        invalid = dict(base, draft=base["draft"] * 257, verifier=base["verifier"] * 257)
        with self.assertRaises(ProtocolError):
            decode_record(invalid)

    def test_rng_is_replayable_and_zero_seed_is_defined(self):
        left = _XorShift64Star(77)
        right = _XorShift64Star(77)
        self.assertEqual([left.uniform() for _ in range(8)], [right.uniform() for _ in range(8)])
        left = _XorShift64Star(0)
        right = _XorShift64Star(0)
        self.assertEqual([left.uniform() for _ in range(4)], [right.uniform() for _ in range(4)])

    def test_cli_rejects_malformed_and_overlong_records_with_bounded_errors(self):
        invalid_json = subprocess.run(
            [sys.executable, "-m", "speculative_decoding_runtime.cli"],
            input=b"{bad json}\n",
            capture_output=True,
            cwd=PROJECT_ROOT,
            check=False,
        )
        self.assertEqual(invalid_json.returncode, 2)
        self.assertEqual(invalid_json.stdout, b"")
        self.assertLessEqual(len(invalid_json.stderr), 600)

        nested_json = subprocess.run(
            [sys.executable, "-m", "speculative_decoding_runtime.cli"],
            input=b"[" * 1_100 + b"]" * 1_100 + b"\n",
            capture_output=True,
            cwd=PROJECT_ROOT,
            check=False,
        )
        self.assertEqual(nested_json.returncode, 2)
        self.assertEqual(nested_json.stdout, b"")
        self.assertLessEqual(len(nested_json.stderr), 600)

        output = StringIO()
        with self.assertRaisesRegex(ProtocolError, "exceeds"):
            process_stream(BytesIO(b"x" * (MAX_LINE_BYTES + 1)), output)
        self.assertEqual(output.getvalue(), "")


class ControllerTests(unittest.TestCase):
    def test_controller_uses_history_and_respects_bounds(self):
        controller = DraftLengthController(
            ControllerConfig(minimum=2, maximum=12, initial=6, target_latency_ms=10.0, safety_margin=0.1)
        )
        self.assertEqual(controller.observe(8, 10, 7.0), 8)
        self.assertEqual(controller.observe(8, 10, 7.0), 10)
        self.assertEqual(controller.observe(0, 10, 20.0), 10)
        self.assertEqual(controller.observe(0, 10, 30.0), 8)
        for _ in range(10):
            controller.observe(0, 10, 30.0)
        self.assertGreaterEqual(controller.length, 2)
        self.assertLessEqual(controller.length, 12)


if __name__ == "__main__":
    unittest.main()
