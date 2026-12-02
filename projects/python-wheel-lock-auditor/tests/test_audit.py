from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]
TARGET = "linux,python_version=3.12,implementation=cp,abi=cp312,platform=manylinux_2_17_x86_64"


def run(fixture: str, *args: str) -> subprocess.CompletedProcess[str]:
    env = dict(os.environ)
    env["PYTHONPATH"] = str(PROJECT) + os.pathsep + env.get("PYTHONPATH", "")
    return subprocess.run([sys.executable, "-m", "python_wheel_lock_auditor", "--lock",
                           str(PROJECT / "fixtures" / fixture), "--target", TARGET, *args],
                          cwd=PROJECT, env=env, capture_output=True, text=True, check=False)


def report(result: subprocess.CompletedProcess[str]) -> dict:
    return json.loads(result.stdout)


def test_compatible_wheel_and_reproducible_offline_report() -> None:
    first, second = run("compatible.json"), run("compatible.json")
    assert first.returncode == 0 and first.stdout == second.stdout
    assert report(first)["targets"][0]["summary"]["compatible"] is True


def test_constraint_conflict_has_dependency_path() -> None:
    result = run("conflict.json")
    assert result.returncode == 1
    findings = report(result)["targets"][0]["findings"]
    conflict = next(f for f in findings if f["code"] == "VERSION_CONFLICT")
    assert conflict["package"] == "shared"
    assert conflict["dependency_paths"] == ["service", "worker"]


def test_platform_mismatch_is_explicit() -> None:
    result = run("platform-mismatch.json")
    assert result.returncode == 1
    finding = next(f for f in report(result)["targets"][0]["findings"] if f["code"] == "NO_COMPATIBLE_WHEEL")
    assert finding["unsupported"] == [{"feature": "wheel-tag", "reason": "tag-mismatch"}]


def test_marker_gated_missing_dependency_and_bad_target(tmp_path: Path) -> None:
    lock = tmp_path / "lock.json"
    lock.write_text('{"packages":[{"name":"root","version":"1","root":true,"dependencies":{"optional":{"version":"1","marker":"python_version < \'3.0\'"}}}]}', encoding="utf-8")
    env = dict(os.environ, PYTHONPATH=str(PROJECT))
    args = [sys.executable, "-m", "python_wheel_lock_auditor", "--lock", str(lock), "--target", TARGET]
    result = subprocess.run(args, cwd=PROJECT, env=env, capture_output=True, text=True, check=False)
    assert result.returncode == 0 and report(result)["targets"][0]["summary"]["reachable"] == 1
    args[-1] = "broken"
    malformed = subprocess.run(args, cwd=PROJECT, env=env, capture_output=True, text=True, check=False)
    assert malformed.returncode == 2
