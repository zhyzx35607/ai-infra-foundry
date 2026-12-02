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
