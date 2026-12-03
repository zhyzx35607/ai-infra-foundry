import json
import subprocess
import sys
from pathlib import Path

import pytest

from exception_flow import AnalysisConfig, Analyzer


ROOT = Path(__file__).parents[1]
FIXTURE = ROOT / "fixtures" / "flow.py"


def _flows(result):
    return {item["function"].rsplit(":", 1)[-1]: item for item in result["flows"]}


def test_call_chain_handlers_finally_and_dynamic_uncertainty():
    result = Analyzer().analyze([FIXTURE])
    flows = _flows(result)

    propagated = next(item for item in flows["outer"]["raises"] if item["type"] == "SpecificError")
    assert propagated["via"].endswith(":relay")
    assert propagated["origin"]["function"].endswith(":origin")
    assert propagated["trace"]

    diagnostics = result["diagnostics"]
    assert any(
        item["code"] == "handler_match"
        and item["exception"] == "SpecificError"
        and item["handler"] == "DomainError"
        for item in diagnostics
    )
    assert any(item["code"] == "unreachable_handler" and item["handler"] == "SpecificError" for item in diagnostics)
    assert any(item["code"] == "ineffective_handler" and item["handler"] == "OtherError" for item in diagnostics)
    assert flows["dynamic"]["uncertain"] is True
    assert flows["dynamic_constructor"]["uncertain"] is True
    assert flows["unrelated_nested_call"]["uncertain"] is True
    assert flows["unrelated_nested_call"]["raises"] == []
    assert any(item["type"] == "ValueError" for item in flows["builtin_raise"]["raises"])
    assert flows["subclass_handler"]["uncertain"] is False
    assert any(
        item["code"] == "handler_match"
        and item["handler"] == "Exception"
        and item["exception"] == "MixedError"
        for item in diagnostics
    )

    assert [item["type"] for item in flows["finally_override"]["raises"]] == ["FinalError"]
    assert flows["finally_return"]["raises"] == []
    assert [item["type"] for item in flows["finally_reraise"]["raises"]] == ["ValueError"]


def test_cli_json_is_deterministic():
    command = [sys.executable, "-m", "exception_flow", str(FIXTURE)]
    first = subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True)
    second = subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True)

    assert first.stdout == second.stdout
    result = json.loads(first.stdout)
    assert result["schema_version"] == 1
    assert "flows" in result and "diagnostics" in result


def test_node_limit_rejects_oversized_input(tmp_path):
    source = tmp_path / "many.py"
    source.write_text("x = 1\n", encoding="utf-8")
    with pytest.raises(ValueError, match="node limit"):
        Analyzer(AnalysisConfig(max_nodes=1)).analyze([source])

    with pytest.raises(ValueError, match="file limit"):
        Analyzer(AnalysisConfig(max_files=0)).analyze([source])

    truncated = Analyzer(AnalysisConfig(max_call_depth=0)).analyze([FIXTURE])
    assert _flows(truncated)["outer"]["uncertain"] is True
