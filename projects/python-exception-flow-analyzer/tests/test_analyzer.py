import json
from pathlib import Path

import pytest

from exception_flow import AnalysisConfig, Analyzer


ROOT = Path(__file__).parents[1]


def test_fixture_propagation_handlers_and_uncertainty_are_deterministic():
    source = ROOT / "fixtures" / "flow.py"
    analyzer = Analyzer()
    first = analyzer.analyze([source])
    assert first == analyzer.analyze([source])
    relay = next(item for item in first["flows"] if item["function"].endswith(":relay"))
    assert any(item["type"] == "SpecificError" and item["via"].endswith(":origin") for item in relay["raises"])
    dynamic = next(item for item in first["flows"] if item["function"].endswith(":dynamic"))
    assert dynamic["uncertain"] is True
    assert any(item["code"] == "ineffective_handler" for item in first["diagnostics"])
    assert any(item["code"] == "handler_match" and item["exception"] == "SpecificError" for item in first["diagnostics"])
    assert json.dumps(first, sort_keys=True) == json.dumps(analyzer.analyze([source]), sort_keys=True)


def test_limits_reject_oversized_input(tmp_path):
    source = tmp_path / "many.py"
    source.write_text("x = 1\n", encoding="utf-8")
    with pytest.raises(ValueError, match="node limit"):
        Analyzer(AnalysisConfig(max_nodes=1)).analyze([source])
