"""Behavioral coverage for the resolver CLI using isolated input projects."""

import json
import os
import subprocess
import sys
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]


def run_cli(tmp_path: Path, dependencies: list[str], lock: dict | None = None,
            constraints: str | None = None) -> subprocess.CompletedProcess[str]:
    (tmp_path / "pyproject.toml").write_text(
        "[project]\nname = 'fixture'\nversion = '1.0'\ndependencies = "
        + json.dumps(dependencies) + "\n",
        encoding="utf-8",
    )
    if lock is not None:
        (tmp_path / "lock.json").write_text(json.dumps(lock), encoding="utf-8")
    args = [sys.executable, "-m", "pyproject_resolver", "--project", str(tmp_path)]
    if constraints is not None:
        constraint_path = tmp_path / "constraints.txt"
        constraint_path.write_text(constraints, encoding="utf-8")
        args += ["--constraints", str(constraint_path)]
    env = dict(os.environ)
    env["PYTHONPATH"] = str(PROJECT) + os.pathsep + env.get("PYTHONPATH", "")
    return subprocess.run(args, cwd=PROJECT, env=env, text=True, capture_output=True, check=False)


def findings(result: subprocess.CompletedProcess[str]) -> list[dict]:
    assert result.stdout.strip(), result.stderr
    return json.loads(result.stdout)["findings"]


def test_compatible_ranges_and_matching_lock_are_clean(tmp_path: Path) -> None:
    result = run_cli(
        tmp_path,
        ["demo>=1,<3"],
        {"packages": [{"name": "demo", "version": "2.1"}]},
        "demo>=2\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert findings(result) == []


def test_narrow_compatible_constraint_interval_is_not_a_conflict(tmp_path: Path) -> None:
    result = run_cli(tmp_path, ["demo>=1"], constraints="demo<1.1\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert findings(result) == []


def test_conflicting_ranges_report_package_and_locations(tmp_path: Path) -> None:
    result = run_cli(tmp_path, ["demo>=2"], constraints="demo<2\n")
    found = findings(result)
    assert result.returncode == 1
    assert any(item["code"] == "VERSION_CONFLICT" and item["package"] == "demo"
               and item["locations"] for item in found)


def test_marker_gated_dependency_is_checked_when_marker_applies(tmp_path: Path) -> None:
    result = run_cli(
        tmp_path,
        ['demo>=1; python_version >= "3.0"'],
        {"packages": [{"name": "demo", "version": "1.4"}]},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert findings(result) == []


def test_marker_gated_dependency_is_ignored_when_marker_does_not_apply(tmp_path: Path) -> None:
    result = run_cli(
        tmp_path,
        ['demo>=1; python_version < "1"'],
        {"packages": []},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert findings(result) == []


def test_missing_lock_pin_is_actionable(tmp_path: Path) -> None:
    result = run_cli(tmp_path, ["demo>=1"], {"packages": []})
    found = findings(result)
    assert result.returncode == 1
    assert any(item["code"] == "LOCK_MISSING" and item["package"] == "demo" for item in found)


def test_unsupported_syntax_has_explicit_diagnostic(tmp_path: Path) -> None:
    result = run_cli(tmp_path, ["demo @ https://example.invalid/demo.whl"])
    assert result.returncode == 2
    assert "unsupported" in result.stdout.lower()


def test_json_output_is_repeatable(tmp_path: Path) -> None:
    # The lock is intentionally incomplete so the output includes a finding.
    first = run_cli(tmp_path, ["zeta>=1", "alpha<2"], {"packages": []})
    second = run_cli(tmp_path, ["zeta>=1", "alpha<2"], {"packages": []})
    assert first.returncode == second.returncode == 1
    assert first.stdout == second.stdout
