import json
from pathlib import Path

from python_serialization_auditor import analyze_path, analyze_source

FIXTURES = Path(__file__).parent / "fixtures"


def test_tainted_pickle_and_safe_yaml_barrier():
    result = analyze_source("import pickle\nx = input()\ny = pickle.loads(x)\n", "demo.py")
    assert result["findings"][0]["severity"] == "critical"
    assert result["findings"][0]["line"] == 3
    assert result["findings"][0]["evidence"][0]["line"] == 2
    safe = analyze_source("import yaml\nx = input()\ny = yaml.safe_load(x)\n")
    assert safe["findings"] == []


def test_cli_outputs_deterministic_repository_summary(capsys):
    result = analyze_path(FIXTURES)
    assert result["files_scanned"] == 2
    assert result["boundaries"] == 2
    assert result["summary"]["critical"] == 1
    assert result["findings"][0]["recommendation"]
    assert json.dumps(result, sort_keys=True) == json.dumps(analyze_path(FIXTURES), sort_keys=True)


def test_safe_load_is_a_boundary_and_json_is_not_a_validator():
    safe = analyze_source("import yaml\nvalue = yaml.safe_load(input())\n")
    assert safe["boundaries"][0]["kind"] == "deserialize"
    tainted = analyze_source("import pickle, json\nvalue = pickle.loads(json.loads(input()))\n")
    assert tainted["findings"][0]["severity"] == "critical"


def test_parse_error_is_reported():
    result = analyze_source("def broken(:\n", "broken.py")
    assert result["parse_error"]["line"] == 1
