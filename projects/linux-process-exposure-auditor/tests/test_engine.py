import json
from pathlib import Path

from exposure_auditor import analyze, compare

FIXTURES = Path(__file__).parent / "fixtures"


def load(name):
    return json.loads((FIXTURES / name).read_text())


def test_snapshot_capability_and_incomplete_metadata_findings():
    result = analyze(load("exposed.json"))
    rules = {finding["rule_id"] for finding in result["findings"]}
    assert {"CAP-003", "NS-001", "NS-002"} <= rules
    assert any(issue["reason"] == "missing_or_invalid_mapping" for issue in result["unknowns"])
    assert all(finding["evidence_paths"] and finding["confidence"] for finding in result["findings"])


def test_diff_tracks_capability_drops_namespace_changes_and_new_exposure():
    result = compare(load("before.json"), load("after.json"))
    findings = {(finding["rule_id"], finding["severity"]) for finding in result["findings"]}
    assert ("DIFF-CAP-DROP", "info") in findings
    assert ("DIFF-NS-CHANGE", "warning") in findings
    assert ("DIFF-CAP-ADD", "high") in findings
    assert result["unknowns"]


def test_host_namespace_entry_gets_specific_high_exposure_attribution():
    before = load("before.json")
    after = load("after.json")
    before["processes"][0]["namespaces"]["mnt"] = "isolated"
    after["processes"][0]["namespaces"]["mnt"] = "host"
    result = compare(before, after)
    assert any(finding["rule_id"] == "DIFF-NS-HOST-ENTRY" for finding in result["findings"])
