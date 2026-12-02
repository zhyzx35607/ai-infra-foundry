import json
import subprocess
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).parents[1]))

import pytest

from python_isolation_planner.planner import PolicyError, plan

FIXTURES = Path(__file__).parents[1] / "fixtures"


def fixture(name: str) -> dict[str, Any]:
    return json.loads((FIXTURES / name).read_text())


def test_plan_is_deterministic_and_never_claims_uninstalled_limits_are_enforced() -> None:
    document = fixture("linux.json")
    first = plan(document["task"], document["platform"])
    assert first == plan(document["task"], document["platform"])
    assert first["controls"]["memory_limit"]["status"] == "advisory"
    assert first["controls"]["filesystem_read_write_boundary"]["status"] == "unsupported"
    assert first["gaps"] == ["memory_limit", "process_count_limit"]
    assert first["execution_performed"] is False


def test_unsupported_platform_and_cli_explain_gap() -> None:
    document = fixture("unsupported.json")
    result = plan(document["task"], document["platform"])
    assert result["controls"]["memory_limit"]["status"] == "unsupported"
    proc = subprocess.run([sys.executable, "-m", "python_isolation_planner", "--explain"],
                          input=json.dumps(document), text=True, capture_output=True, check=True,
                          cwd=Path(__file__).parents[1])
    assert json.loads(proc.stdout)["gaps"] == ["memory_limit", "cpu_limit"]


@pytest.mark.parametrize("path", ["relative/path", "/safe/../escape", "/nul\x00path"])
def test_paths_reject_non_absolute_traversal_and_nul(path: str) -> None:
    task = {"command": ["python"], "working_directory": path}
    with pytest.raises(PolicyError):
        plan(task, {"os_name": "test"})


def test_environment_and_limits_validate() -> None:
    task = {"command": ["python"], "working_directory": "/tmp", "environment": {"LD_PRELOAD": "x\x00"}}
    with pytest.raises(PolicyError):
        plan(task, {"os_name": "test"})
    task = {"command": ["python"], "working_directory": "/tmp", "limits": {"timeout_seconds": 0}}
    with pytest.raises(PolicyError):
        plan(task, {"os_name": "test"})
