import json
import unittest

from perf_multiplex.analyzer import analyze, parse_jsonl


def row(count, enabled=100, running=50, width=8, event="cycles"):
    return json.dumps({"group": "g", "event": event, "count": count, "enabled": enabled,
                       "running": running, "width": width})


class AnalyzerTests(unittest.TestCase):
    def test_unscheduled_partial_and_wraparound(self):
        samples, errors = parse_jsonl([row(200, 100, 0), row(250), row(5)])
        report = analyze(samples, errors)
        event = report["events"][0]
        self.assertEqual(event["wraps"], 1)
        self.assertEqual(event["raw_delta"], 61)
        self.assertEqual(event["scaled_count"], 122)
        self.assertIn("zero_running", event["uncertainty"])
        self.assertIn("multiplexed", event["uncertainty"])

    def test_bad_records_and_durations_are_diagnosed(self):
        samples, errors = parse_jsonl(["{}", row(2, 1, 2)])
        report = analyze(samples, errors)
        self.assertEqual(len(report["diagnostics"]), 2)
        self.assertIn("running_exceeds_enabled", report["events"][0]["uncertainty"])

    def test_report_order_is_deterministic_and_impact_ranked(self):
        rows = [row(2, event="z"), row(2, 100, 25, event="a")]
        first = json.dumps(analyze(*parse_jsonl(rows)), sort_keys=True)
        second = json.dumps(analyze(*parse_jsonl(rows)), sort_keys=True)
        self.assertEqual(first, second)
        self.assertEqual(json.loads(first)["events"][0]["event"], "a")


if __name__ == "__main__":
    unittest.main()
