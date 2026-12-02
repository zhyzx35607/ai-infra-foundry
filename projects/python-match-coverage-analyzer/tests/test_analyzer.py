import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from analyzer import analyze_source


class AnalyzerTests(unittest.TestCase):
    def test_enum_coverage_guards_duplicates_and_dynamic_subject(self):
        source = '''from enum import Enum
class Color(Enum):
    RED = "red"
    BLUE = "blue"
def f(c: Color, x):
    match c:
        case Color.RED: pass
        case Color.RED: pass
    match x:
        case 1 if ready: pass
        case 1: pass
'''
        findings = analyze_source(source, "sample.py")
        self.assertTrue(any(f.kind == "uncovered" and "Color.BLUE" in f.message for f in findings))
        self.assertTrue(any(f.kind == "unreachable" and f.line == 8 for f in findings))
        self.assertTrue(any(f.kind == "unknown-domain" and f.line == 9 for f in findings))
        self.assertFalse(any(f.kind == "unreachable" and f.line == 11 for f in findings))

    def test_nested_or_wildcard_and_budget(self):
        source = "match x:\n case [1, (2 | 3)]: pass\n"
        self.assertTrue(any(f.kind == "unknown-domain" for f in analyze_source(source)))
        many = "match x:\n case _: pass\n" * 2
        self.assertEqual(sum(f.kind == "budget" for f in analyze_source(many, budget=1)), 1)

    def test_cli_json_deterministic_and_locations(self):
        fixture = ROOT / "tests" / "fixtures" / "coverage.py"
        command = [sys.executable, str(ROOT / "analyzer.py"), "--format", "json", str(fixture)]
        first = subprocess.check_output(command, text=True)
        second = subprocess.check_output(command, text=True)
        self.assertEqual(first, second)
        items = json.loads(first)
        self.assertTrue(all(item["line"] > 0 and item["column"] > 0 for item in items))


if __name__ == "__main__":
    unittest.main()
