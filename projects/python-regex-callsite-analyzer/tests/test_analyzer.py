import json
import unittest

from regex_analyzer import analyze_source


class AnalyzerTests(unittest.TestCase):
    def test_flow_risk_safe_and_unresolved_are_distinct(self):
        report = analyze_source('import re\np = "(a+)+$"\nx = input()\nre.search(p, x)\nre.fullmatch("[a-z]+", "fixed")\nre.search(dynamic, data)')
        risky, safe, unknown = report["findings"]
        self.assertEqual(risky["input_flow"], "untrusted")
        self.assertEqual(risky["risk"]["level"], "elevated")
        self.assertIn("heuristic", risky["assessment"])
        self.assertEqual(safe["risk"]["level"], "low")
        self.assertEqual(unknown["risk"]["level"], "unknown")
        self.assertEqual(unknown["input_flow"], "unresolved")

    def test_bounded_and_deterministic(self):
        source = "import re\n" + "re.search('a+', value)\n" * 8
        first = analyze_source(source, max_nodes=5)
        second = analyze_source(source, max_nodes=5)
        self.assertTrue(first["bounded"]["truncated"])
        self.assertEqual(json.dumps(first, sort_keys=True), json.dumps(second, sort_keys=True))


if __name__ == "__main__":
    unittest.main()
