import json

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
    assert evaluate("python_full_version == '3.11' or python_version < '3.10' and os_name == 'posix'", env)


def test_unsupported_expression_and_matrix_limit_fail_safely():
    with pytest.raises(MarkerError, match="unsupported marker variable"):
        evaluate("python_abi == 'cp311'", {})
    too_large = metadata()
    too_large["matrix"]["python_versions"] = ["3.9"] * 257
    with pytest.raises(PlannerError, match="limit is 256"):
        plan(too_large)
