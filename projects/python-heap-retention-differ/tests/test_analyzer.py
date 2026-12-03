import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
import sys

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT))
from heap_retention_differ import SnapshotError, diff_snapshots, load_snapshot

FIXTURES = PROJECT / "fixtures"


class AnalyzerTests(unittest.TestCase):
    def read(self, name):
        return load_snapshot(FIXTURES / name)

    def test_growth_churn_and_site_attribution(self):
        result = diff_snapshots(self.read("persistent-before.json"), self.read("persistent-after.json"))
        self.assertEqual(result["bytes"]["net_growth"], 120)
        self.assertEqual(result["churn_bytes"], 60)
        self.assertEqual(result["growth_by_type_site"], [
            {"type": "bytes", "site": "cache.py:8", "bytes": 120},
            {"type": "tuple", "site": "worker.py:4", "bytes": 30},
        ])
        self.assertEqual(result["retention_roots"][0]["retained_growth"], 120)
        self.assertEqual(result["retention_roots"][0]["path"], ["global", "cache"])

    def test_shared_reference_retention_stops_at_common_ancestor(self):
        before = {"format": "python-heap-snapshot", "version": 1, "roots": ["root"], "objects": [
            {"id": "root", "type": "dict", "site": "main", "size": 1, "refs": ["left", "right"]},
            {"id": "left", "type": "list", "site": "left", "size": 1, "refs": ["shared"]},
            {"id": "right", "type": "list", "site": "right", "size": 1, "refs": ["shared"]},
            {"id": "shared", "type": "bytes", "site": "buf", "size": 1, "refs": []}]}
        after = json.loads(json.dumps(before))
        after["objects"][-1]["size"] = 9
        result = diff_snapshots(before, after)
        attribution = {row["id"]: row["retained_growth"] for row in result["retention_roots"]}
        self.assertEqual(attribution, {"root": 8})

    def test_configured_identity_avoids_id_churn(self):
        before = self.read("persistent-before.json")
        after = self.read("persistent-after-renumbered.json")
        result = diff_snapshots(before, after, ("type", "site"))
        self.assertEqual(result["counts"]["new"], 0)
        self.assertEqual(result["counts"]["removed"], 0)
        self.assertEqual(result["bytes"]["net_growth"], 120)

    def test_missing_reference_rejected(self):
        with self.assertRaisesRegex(SnapshotError, "references missing object"):
            self.read("missing-edge.json")

    def test_cli_json_is_deterministic_and_rejects_bad_input(self):
        env = {"PYTHONPATH": str(PROJECT)}
        command = [sys.executable, "-m", "heap_retention_differ", str(FIXTURES / "persistent-before.json"),
                   str(FIXTURES / "persistent-after.json"), "--format", "json"]
        first = subprocess.run(command, cwd=PROJECT, env=env, text=True, capture_output=True)
        second = subprocess.run(command, cwd=PROJECT, env=env, text=True, capture_output=True)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(first.stdout, second.stdout)
        bad = subprocess.run([sys.executable, "-m", "heap_retention_differ", str(FIXTURES / "missing-edge.json"),
                              str(FIXTURES / "persistent-after.json")], cwd=PROJECT, env=env, text=True, capture_output=True)
        self.assertEqual(bad.returncode, 2)

    def test_oversized_input_rejected_before_parsing(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "large.json"
            path.write_bytes(b" " * (32 * 1024 * 1024 + 1))
            with self.assertRaisesRegex(SnapshotError, "byte limit"):
                load_snapshot(path)


if __name__ == "__main__":
    unittest.main()
