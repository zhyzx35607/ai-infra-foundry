import json
from pathlib import Path

from mutable_alias_analyzer.analyzer import analyze_paths, analyze_source

FIXTURES = Path(__file__).parent / "fixtures"


def test_alias_mutation_summary_and_closure_have_locations():
    report = analyze_source("""\
def f(items):
    alias = items
    alias.append(1)
    def later():
        items.clear()
    return later
""", "sample.py")
    mutation = next(item for item in report["findings"] if item["kind"] == "mutation")
    assert mutation["mutation_site"]["line"] == 3
    assert mutation["alias_path"] == ["param:items", "alias"]
    assert any(item["kind"] == "closure_escape" for item in report["findings"])


def test_destructuring_container_members_and_unknown_call():
    report = analyze_source("""\
def f(items):
    pair = [items]
    (first,) = pair
    first.append(1)
    consume(first)
""")
    assert any(item["kind"] == "mutation" for item in report["findings"])
    assert any(item["kind"] == "unknown_call_escape" for item in report["findings"])


def test_suppression_and_deterministic_reports():
    source = "def f(x):\n    y = x\n    y.clear()  # alias-analyzer: ignore mutation\n"
    assert [item["kind"] for item in analyze_source(source)["findings"]] == ["alias"]
    first = analyze_paths([FIXTURES])
    second = analyze_paths([FIXTURES])
    assert first == second
    assert first["summary"]["finding_count"] > 0


def test_cli_committed_fixtures_json_locations_and_negative(capsys):
    from mutable_alias_analyzer.cli import main

    assert main(["--format", "json", str(FIXTURES / "positive.py")]) == 1
    stdout = capsys.readouterr().out
    parsed = json.loads(stdout)
    mutation = next(item for item in parsed["findings"] if item["kind"] == "mutation")
    assert mutation["mutation_site"]["line"] == 4
    assert "param:seed" in mutation["alias_path"]
    assert main(["--format", "json", str(FIXTURES / "negative.py")]) == 0
    assert json.loads(capsys.readouterr().out)["findings"] == []
