import json
from pathlib import Path

from python_taint_auditor import analyze_path, analyze_source


def test_assignment_interprocedural_and_sanitizer_paths():
    result = analyze_source('''
def relay(value):
    return value

raw = input()
clean = html.escape(raw)
eval(relay(raw))
eval(clean)
''')
    assert [(f["source_location"]["line"], f["sink_location"]["line"]) for f in result["findings"]] == [(5, 7)]
    kinds = [step["kind"] for step in result["findings"][0]["path"]]
    assert kinds[0] == "source"
    assert "assignment" in kinds and "parameter" in kinds and "return" in kinds
    assert kinds[-1] == "sink"


def test_recursion_is_bounded_and_diagnosed():
    result = analyze_source('''
def recur(value):
    return recur(value)

eval(recur(input()))
''', max_depth=3)
    assert result["findings"]
    assert any(d["kind"] == "recursion_limit" for d in result["diagnostics"])
    assert result["findings"][0]["confidence"] == "medium"


def test_branch_merge_and_synthetic_package_locations(tmp_path: Path):
    file = tmp_path / "vulnerable.py"
    file.write_text('''def sinker(value):
    eval(value)

if flag:
    data = input()
else:
    data = "safe"
sinker(data)
''', encoding="utf-8")
    result = analyze_path(tmp_path)
    finding = result["findings"][0]
    assert finding["source_location"]["line"] == 5
    assert finding["sink_location"]["line"] == 2
    assert finding["sink_location"]["file"].endswith("vulnerable.py")


def test_malformed_oversized_and_json_policy(tmp_path: Path):
    malformed = analyze_source("def broken(:")
    assert malformed["parse_error"]["line"] == 1
    oversized = analyze_source("#" + "x" * 1_000_000)
    assert oversized["diagnostics"][0]["kind"] == "input_limit"
    policy = tmp_path / "policy.json"
    policy.write_text(json.dumps({"version": 1, "sources": ["read_secret"], "sanitizers": [], "sinks": ["danger"]}), encoding="utf-8")
    assert analyze_source("danger(read_secret())", policy=__import__("python_taint_auditor").load_policy(policy))["findings"][0]["sink"] == "danger"
