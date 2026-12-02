import json
from pathlib import Path

from exposure_auditor import analyze, compare

FIXTURES = Path(__file__).parent / "fixtures"


def load(name):
    return json.loads((FIXTURES / name).read_text())


def test_snapshot_reports_capability_exposure_and_incomplete_metadata():
    result = analyze(load("exposed.json"))
    rules = {finding["rule_id"] for finding in result["findings"]}
    assert {"CAP-003", "NS-001", "NS-002"} <= rules
    assert any(unknown["reason"] in {"metadata_missing", "missing_or_invalid_mapping"} for unknown in result["unknowns"])
    assert all(f["evidence_paths"] and f["confidence"] for f in result["findings"])


def test_comparison_attributes_dropped_capabilities_namespace_change_and_new_exposure():
    result = compare(load("before.json"), load("after.json"))
    rules = [finding["rule_id"] for finding in result["findings"]]
    assert "DIFF-CAP-DROP" in rules
    assert "DIFF-NS-CHANGE" in rules
    assert any(f["rule_id"] == "DIFF-CAP-ADD" and f["severity"] == "high" for f in result["findings"])
    assert result["unknowns"]


def test_analysis_output_is_stable():
    snapshot = load("exposed.json")
    assert json.dumps(analyze(snapshot), sort_keys=True) == json.dumps(analyze(snapshot), sort_keys=True)
