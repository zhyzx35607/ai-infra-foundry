import json
from pathlib import Path

from python_taint_flow import analyze_path, analyze_source, load_policy
from python_taint_flow.cli import main


def test_direct_alias_sanitizer_and_interprocedural_return():
    result = analyze_source("""\
def relay(value):
    return value
raw = input()
alias = raw
eval(alias)
clean = html.escape(input())
eval(clean)
exec(relay(input()))
def read_caller_local():
    eval(caller_local)

def invoke_with_local():
    caller_local = input()
    read_caller_local()

invoke_with_local()
""")
    assert [(item["sink"], item["sink_location"]["line"]) for item in result["findings"]] == [("eval", 5), ("exec", 8)]
    assert [step["kind"] for step in result["findings"][1]["path"]][-2:] == ["return", "sink"]
    assert result["findings"][0]["source_location"]["line"] == 3


def test_unsupported_constructs_are_diagnosed_and_paths_are_stable(tmp_path: Path):
    fixture = Path(__file__).parent / "fixtures" / "flows.py"
    first = analyze_path(fixture)
    second = analyze_path(fixture)
    assert first == second
    assert [finding["sink"] for finding in first["findings"]] == ["eval", "exec", "os.system"]
    assert any(diagnostic["feature"] == "For" for diagnostic in first["diagnostics"])
    assert first["findings"][0]["path"][0]["kind"] == "source"


def test_attribute_sources_keyword_sinks_and_distinct_same_line_flows():
    fixture = Path(__file__).parent / "fixtures" / "edge_flows.py"
    first = analyze_path(fixture)
    second = analyze_path(fixture)
    assert first == second
    findings = first["findings"]
    assert len(findings) == 5
    assert [finding["sink"] for finding in findings] == ["db.execute"] * 5
    same_line = [finding for finding in findings if finding["sink_location"]["line"] == 4]
    assert len(same_line) == 2
    assert len({finding["sink_location"]["column"] for finding in same_line}) == 2
    returned = next(finding for finding in findings if finding["sink_location"]["line"] == 10)
    assert [step["kind"] for step in returned["path"]][-3:] == ["return", "assignment", "sink"]
    loop_flow = next(finding for finding in findings if finding["sink_location"]["line"] == 17)
    assert any(step["kind"] == "assignment" and step["name"] == "item" for step in loop_flow["path"])
    assert all(finding["confidence"] == "medium" for finding in findings)
    assert {diagnostic["feature"] for diagnostic in first["diagnostics"]} >= {
        "Attribute",
        "Subscript",
        "For",
    }


def test_policy_validation_and_severity_exit_filter(tmp_path: Path, capsys):
    policy = tmp_path / "policy.json"
    policy.write_text(json.dumps({"version": 1, "sources": ["request.value"], "sanitizers": [], "sinks": ["danger"], "severity": "medium"}), encoding="utf-8")
    assert load_policy(policy)["severity"] == "medium"
    source = tmp_path / "sample.py"
    source.write_text("danger(request.value())\n", encoding="utf-8")
    assert main([str(source), "--policy", str(policy), "--severity", "high", "--format", "json"]) == 0
    assert json.loads(capsys.readouterr().out)["findings"] == []
    assert main([str(source), "--policy", str(policy), "--severity", "medium", "--format", "json"]) == 1
    assert json.loads(capsys.readouterr().out)["findings"][0]["severity"] == "medium"
