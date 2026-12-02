"""Behavioral checks through the installed-style CLI entry point."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).parent
PROJECT = ROOT.parent


def run_cli(path: Path) -> tuple[int, dict]:
    env = dict(os.environ)
    env["PYTHONPATH"] = str(PROJECT)
    result = subprocess.run(
        [sys.executable, "-m", "async_resource_lifetime.cli", str(path)],
        check=False,
        capture_output=True,
        text=True,
        env=env,
    )
    return result.returncode, json.loads(result.stdout)


def test_cli_reports_leak_paths_and_classifies_uncertainty() -> None:
    status, report = run_cli(ROOT / "fixtures")
    assert status == 1
    findings = report["findings"]
    by_file = {}
    for finding in findings:
        by_file.setdefault(Path(finding["location"]["file"]).name, []).append(finding)
    assert by_file["leaks.py"]
    assert by_file["leaks.py"][0]["location"]["line"] == 2
    assert by_file["exception_path.py"][0]["exit"]["kind"] == "return"
    assert by_file["uncertain_alias.py"][0]["confidence"] == "uncertain"
    assert not by_file.get("safely_closed.py")
