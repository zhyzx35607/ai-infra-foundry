from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from type_narrowing_analyzer import analyze_source


def rules(source: str) -> list[str]:
    return [item["rule_id"] for item in analyze_source(source)["findings"]]


def test_proves_type_literal_and_termination_contradictions():
    source = (Path(__file__).parent / "fixtures" / "proven.py").read_text()
    result = analyze_source(source, "proven.py")
    found = result["findings"]
    assert {"TN100", "TN101", "TN102"} <= {item["rule_id"] for item in found}
    assert all(item["file"] == "proven.py" and item["line"] > 0 and item["column"] >= 0 for item in found)


def test_dynamic_calls_and_unsupported_flow_suppress_unsound_claims():
    source = (Path(__file__).parent / "fixtures" / "uncertain.py").read_text()
    result = analyze_source(source)
    assert not any(item["rule_id"] == "TN101" for item in result["findings"])
    assert {item["kind"] for item in result["diagnostics"]} == {"unknown-flow"}


def test_boolean_composition_and_none_narrowing():
    source = '''\ndef f(x):\n    if x is None or isinstance(x, int):\n        if x is not None and not isinstance(x, (str, float, bool, bytes, list, dict, tuple, set, complex, type, object)):\n            return 1\n    if x is None:\n        if x is not None:\n            return 2\n'''
    result = analyze_source(source)
    assert "TN101" in [f["rule_id"] for f in result["findings"]]


def test_source_size_limit_is_explicit():
    result = analyze_source("x = 1\n" * 200_000)
    assert result["findings"] == []
    assert result["diagnostics"][0]["kind"] == "unknown-flow"


def test_builtin_subtyping_and_object_do_not_create_false_contradictions():
    source = '''\ndef f(x):
    if isinstance(x, int):
        if isinstance(x, bool):
            pass
    if isinstance(x, object):
        if isinstance(x, str):
            pass
'''
    findings = analyze_source(source)["findings"]
    assert not any(item["rule_id"] == "TN101" for item in findings)
    assert not any(item["rule_id"] == "TN102" and item["line"] == 4 for item in findings)
