"""High-signal end-to-end checks for supported inputs and graph behavior."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]


def run(tmp_path: Path, metadata: str, lock_name: str, lock: str, *options: str) -> subprocess.CompletedProcess[str]:
    (tmp_path / "pyproject.toml").write_text(metadata, encoding="utf-8")
    (tmp_path / lock_name).write_text(lock, encoding="utf-8")
    env = dict(os.environ)
    env["PYTHONPATH"] = str(PROJECT) + os.pathsep + env.get("PYTHONPATH", "")
    return subprocess.run([sys.executable, "-m", "python_lock_auditor", "--project", str(tmp_path), *options],
                          cwd=PROJECT, env=env, capture_output=True, text=True, check=False)


def report(result: subprocess.CompletedProcess[str]) -> dict:
    return json.loads(result.stdout)


def test_poetry_graph_reports_missing_orphan_and_cycle(tmp_path: Path) -> None:
    result = run(tmp_path, '[project]\nname="sample"\nversion="1"\ndependencies=["root>=1"]\n',
                 "poetry.lock", '[[package]]\nname="root"\nversion="1.0"\n[package.dependencies]\nleaf="^1"\n'
                 '[[package]]\nname="leaf"\nversion="2.0"\n[package.dependencies]\nroot="*"\n'
                 '[[package]]\nname="unused"\nversion="3.0"\n')
    data = report(result)
    assert result.returncode == 1
    assert {item["code"] for item in data["findings"]} == {"LOCK_VERSION_MISMATCH", "LOCK_ORPHAN", "DEPENDENCY_CYCLE"}
    assert [edge["from"] for edge in data["graph"]["edges"]] == ["leaf", "root"]


def test_json_lock_consistent_and_optional_extra_gating(tmp_path: Path) -> None:
    metadata = '[project]\nname="sample"\nversion="1"\ndependencies=["base>=1"]\n'
    metadata += '[project.optional-dependencies]\ntest=["testdep>=2"]\n'
    lock = ('{"packages":[{"name":"base","version":"1.2"},'
            '{"name":"testdep","version":"2.1","marker":"extra == \\\"test\\\""}]}')
    skipped = run(tmp_path, metadata, "lock.json", lock)
    assert skipped.returncode == 0 and report(skipped)["summary"]["direct"] == 1
    selected = run(tmp_path, metadata, "lock.json", lock, "--extra", "test")
    assert selected.returncode == 0 and report(selected)["summary"]["direct"] == 2


def test_marker_exclusion_and_determinism(tmp_path: Path) -> None:
    metadata = '[project]\nname="sample"\nversion="1"\ndependencies=["future; python_version >= \'99\'"]\n'
    lock = '{"packages":[]}'
    first = run(tmp_path, metadata, "lock.json", lock)
    second = run(tmp_path, metadata, "lock.json", lock)
    assert first.returncode == 0 and first.stdout == second.stdout


def test_pipenv_and_requirements_lock_parsing(tmp_path: Path) -> None:
    metadata = '[project]\nname="sample"\nversion="1"\ndependencies=["demo==1.0"]\n'
    result = run(tmp_path, metadata, "Pipfile.lock", '{"default":{"demo":{"version":"==1.0"}}}')
    assert result.returncode == 0
    result = run(tmp_path, metadata, "requirements.lock", "demo==1.0\n")
    assert result.returncode == 0


def test_malformed_bounded_input_and_policy_exit(tmp_path: Path) -> None:
    malformed = run(tmp_path, '[project]\nname="sample"\nversion="1"\ndependencies=["demo"]\n',
                     "lock.json", "{}")
    assert malformed.returncode == 2 and report(malformed)["diagnostics"][0]["code"] == "invalid-lock"
    warning = run(tmp_path, '[project]\nname="sample"\nversion="1"\ndependencies=["demo"]\n',
                  "lock.json", '{"packages":[{"name":"stray","version":"1"}]}', "--fail-on", "warning")
    assert warning.returncode == 1 and report(warning)["findings"][0]["code"] == "LOCK_MISSING"
    quiet = run(tmp_path, '[project]\nname="sample"\nversion="1"\ndependencies=["demo"]\n',
                "lock.json", '{"packages":[{"name":"stray","version":"1"}]}', "--fail-on", "never")
    assert quiet.returncode == 0
