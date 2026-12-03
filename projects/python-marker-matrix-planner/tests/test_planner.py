import json
import subprocess
import sys
from pathlib import Path

import pytest

from python_marker_matrix_planner import PlannerError, plan
from python_marker_matrix_planner.markers import MarkerError, evaluate


def metadata():
    return {
        "matrix": {
            "python_versions": ["3.9", "3.11.2"], "implementations": ["cpython"],
            "operating_systems": ["Linux", "Windows"], "architectures": ["x86_64"],
        },
        "required_packages": ["core", "win-only"],
        "requirements": [
            {"name": "core", "version": "1", "dependencies": [
                {"name": "win-only", "version": "2",
                 "marker": "(sys_platform == 'win32' and python_version >= '3.10') or implementation_name == 'pypy'"},
                {"name": "backport", "version": "1",
                 "marker": "python_version < '3.10'"},
            ]},
            {"name": "core", "version": "2", "marker": "python_version >= '3.11'"},
            {"name": "unknown", "marker": "python_abi == 'cp311'"},
        ],
    }


def test_nested_markers_matrix_coverage_conflicts_and_unsupported_are_inspectable():
    result = plan(metadata())
    assert result["environment_count"] == 4
    linux_old = next(item for item in result["environments"] if item["label"].startswith("3.9-")
                     and item["environment"]["platform_system"] == "Linux")
    assert {item["name"] for item in linux_old["active"]} == {"core", "backport"}
    assert linux_old["missing_coverage"] == ["win-only"]
    assert "unknown" in {item["name"] for item in linux_old["inactive"]}
    assert any(item["code"] == "UNSUPPORTED_MARKER" for item in linux_old["diagnostics"])
    windows_new = next(item for item in result["environments"] if item["label"].startswith("3.11.2-")
                       and item["environment"]["platform_system"] == "Windows")
    assert windows_new["missing_coverage"] == []
    assert windows_new["conflicts"][0]["versions"] == ["1", "2"]
    assert any(item["code"] == "UNSUPPORTED_MARKER" for item in windows_new["diagnostics"])
    assert json.dumps(result, sort_keys=True) == json.dumps(plan(metadata()), sort_keys=True)


def test_version_comparisons_and_boolean_precedence():
    env = {"python_version": "3.11", "python_full_version": "3.11.0",
           "implementation_name": "cpython", "sys_platform": "linux",
           "platform_system": "Linux", "platform_machine": "x86_64", "os_name": "posix"}
    assert evaluate("python_full_version >= '3.10.1' and python_version < '3.12'", env)
    assert evaluate("implementation_name == 'pypy' or os_name == 'posix' and sys_platform in 'linux,win32'", env)
    assert not evaluate("implementation_name == 'pypy' or os_name == 'nt' and sys_platform == 'linux'", env)
    assert evaluate("platform_system not in 'Windows, Darwin'", env)
    env["python_version"] = "3." + "9" * 5000
    assert evaluate("python_version > '3.10'", env)


def test_unsupported_expression_and_matrix_limit_fail_safely():
    with pytest.raises(MarkerError, match="unsupported marker variable"):
        evaluate("python_abi == 'cp311'", {})
    at_limit = metadata()
    at_limit["matrix"]["python_versions"] = ["3.9"]
    at_limit["matrix"]["operating_systems"] = ["Linux"]
    at_limit["matrix"]["architectures"] = [f"arch-{index}" for index in range(256)]
    assert plan(at_limit)["environment_count"] == 256
    too_large = metadata()
    too_large["matrix"]["python_versions"] = ["3.9"] * 257
    with pytest.raises(PlannerError, match="limit is 256"):
        plan(too_large)


def test_same_marker_records_preserve_conflicts_and_dependency_paths():
    data = metadata()
    data["requirements"] = [
        {"name": "app", "version": "1", "dependencies": [
            {"name": "shared_lib", "version": "1.0", "marker": "os_name == 'posix'"},
            {"name": "shared-lib", "version": "2.0", "marker": "os_name == 'posix'"},
        ]}
    ]
    linux = next(
        environment for environment in plan(data)["environments"]
        if environment["environment"]["platform_system"] == "Linux"
    )
    conflict = next(item for item in linux["conflicts"] if item["package"] == "shared-lib")
    assert conflict["versions"] == ["1.0", "2.0"]
    assert conflict["paths"] == [["app", "shared-lib"], ["app", "shared_lib"]]


def test_marker_bounds_and_malformed_syntax_are_explicit():
    with pytest.raises(MarkerError, match="4096 characters"):
        evaluate("x" * 4097, {})
    too_many_tokens = "extra == '' or " * 129 + "extra == ''"
    with pytest.raises(MarkerError, match="512 tokens"):
        evaluate(too_many_tokens, {})
    with pytest.raises(MarkerError, match="nesting limit"):
        evaluate("(" * 65 + "python_version == '3.11'" + ")" * 65, {})
    with pytest.raises(MarkerError, match="quoted strings"):
        evaluate("python_version == 3.11", {})
    with pytest.raises(MarkerError, match="unsupported syntax"):
        evaluate("python_version == '3.11'; import os", {})


def test_cli_reads_local_fixture_and_emits_stable_json():
    project = Path(__file__).resolve().parents[1]
    fixture = project / "fixtures" / "scenarios.json"
    command = [sys.executable, "-m", "python_marker_matrix_planner", str(fixture)]
    first = subprocess.run(command, cwd=project, check=True, capture_output=True, text=True)
    second = subprocess.run(command, cwd=project, check=True, capture_output=True, text=True)
    assert first.stdout == second.stdout
    report = json.loads(first.stdout)
    assert report["environment_count"] == 4
    assert any(
        diagnostic["code"] == "UNSUPPORTED_MARKER"
        for environment in report["environments"]
        for diagnostic in environment["diagnostics"]
    )
    oversized = project / "fixtures" / "oversized-matrix.json"
    limited = subprocess.run(
        [sys.executable, "-m", "python_marker_matrix_planner", str(oversized)],
        cwd=project, capture_output=True, text=True, check=False,
    )
    assert limited.returncode == 2
    assert "272 environments; limit is 256" in json.loads(limited.stderr)["error"]
