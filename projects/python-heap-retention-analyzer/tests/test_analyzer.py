import json
import subprocess
import sys
from pathlib import Path

from python_heap_retention_analyzer import analyze, load_snapshot

HERE = Path(__file__).parent


def test_cli_fixture_reports_retained_bytes_and_is_deterministic():
    command = [sys.executable, "-m", "python_heap_retention_analyzer.cli", str(HERE / "fixtures" / "after.json"), "--previous", str(HERE / "fixtures" / "before.json"), "--select", "payload"]
    first = subprocess.check_output(command, cwd=HERE.parent, text=True)
    second = subprocess.check_output(command, cwd=HERE.parent, text=True)
    assert first == second
    report = json.loads(first)
    assert report["objects"]["reachable_bytes"] == 192
    assert report["retained_types"]["app.Item"] == {"count": 1, "bytes": 128}
    assert report["selected_paths"]["payload"] == ["root", "payload"]
    assert report["diff"]["types"]["app.Item"]["retained_bytes"] == 128
    assert report["diff"]["churn"]["app.Item"] == {"allocations": 5, "frees": 4}


def test_cycle_and_missing_reference_are_bounded_and_diagnostic():
    snapshot = load_snapshot(HERE / "fixtures" / "cyclic-truncated.json")
    report = analyze(snapshot, max_nodes=2, max_edges=2, selected=("a", "not-there"))
    assert report["diagnostics"]["traversal_limited"]
    assert report["diagnostics"]["missing_reference_count"] == 1
    assert not report["complete"]
    assert report["selected_paths"]["a"] == ["root", "a"]
    assert report["selected_paths"]["not-there"] is None
