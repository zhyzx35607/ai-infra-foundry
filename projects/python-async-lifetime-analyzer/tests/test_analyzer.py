import json
import subprocess
import sys
from pathlib import Path

from python_async_lifetime_analyzer import analyze_source

ROOT = Path(__file__).parent


def test_reports_bare_coroutine_and_unjoined_task_with_locations():
    result = analyze_source((ROOT / "fixtures/leak.py").read_text())
    codes = [finding.code for finding in result.findings]
    assert codes == ["potentially-unjoined-task", "unawaited-coroutine"]
    assert [finding.span.line for finding in result.findings] == [7, 11]


def test_await_and_taskgroup_are_safe():
    result = analyze_source((ROOT / "fixtures/safe.py").read_text())
    assert result.findings == ()
    assert [t["status"] for f in result.functions for t in f["tasks"]] == ["joined", "joined"]


def test_cli_json_is_stable_and_severity_threshold(tmp_path):
    fixture = ROOT / "fixtures/leak.py"
    command = [sys.executable, "-m", "python_async_lifetime_analyzer", str(fixture), "--format", "json"]
    first = subprocess.run(command, cwd=ROOT.parent, text=True, capture_output=True, check=True).stdout
    second = subprocess.run(command, cwd=ROOT.parent, text=True, capture_output=True, check=True).stdout
    assert first == second
    data = json.loads(first)
    assert [(f["code"], f["span"]["line"]) for f in data["findings"]] == [
        ("potentially-unjoined-task", 7), ("unawaited-coroutine", 11)]
    failed = subprocess.run(command + ["--fail-on", "warning"], cwd=ROOT.parent,
                            text=True, capture_output=True)
    assert failed.returncode == 1
