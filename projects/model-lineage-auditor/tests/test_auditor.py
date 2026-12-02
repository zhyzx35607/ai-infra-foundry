import json
import subprocess
import sys
from pathlib import Path

from model_lineage_auditor.auditor import audit

ROOT = Path(__file__).parents[1]


def load_fixture(name):
    return json.loads((ROOT / "fixtures" / name).read_text(encoding="utf-8"))


def test_valid_fixture_has_no_findings():
    assert audit(load_fixture("valid.json")) == []


def test_inconsistent_fixture_has_stable_evidence_and_ids():
    findings = audit(load_fixture("inconsistent.json"))
    pairs = [(finding["id"], finding["evidence"]) for finding in findings]
    assert pairs == [
        ("MLA-DATASET-MISMATCH", "cards/inconsistent.json.dataset"),
        ("MLA-EVALUATION-DATASET-MISMATCH", "cards/inconsistent.json.evaluations[0].dataset"),
        ("MLA-EVALUATION-METRICS-MISMATCH", "cards/inconsistent.json.evaluations[0].metrics"),
        ("MLA-FRAMEWORK-MISMATCH", "cards/inconsistent.json.framework"),
        ("MLA-LICENSE-MISMATCH", "cards/inconsistent.json.license"),
        ("MLA-MISSING-PROVENANCE", "records/model.json.inputs[2]"),
    ]


def test_cli_output_is_deterministic():
    command = [sys.executable, "-m", "model_lineage_auditor.cli", "fixtures/inconsistent.json"]
    first = subprocess.run(command, cwd=ROOT, check=False, capture_output=True)
    second = subprocess.run(command, cwd=ROOT, check=False, capture_output=True)
    assert first.returncode == second.returncode == 1
    assert first.stdout == second.stdout
    assert json.loads(first.stdout)["summary"]["count"] == 6
