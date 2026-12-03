from pathlib import Path

from async_deadlock import AnalysisLimits, analyze_source

PROJECT_ROOT = Path(__file__).parents[1]


def analyze_fixture(name: str) -> dict[str, object]:
    path = PROJECT_ROOT / "fixtures" / name
    return analyze_source(path.read_text(encoding="utf-8"), str(path))


def test_lock_cycle_has_located_wait_and_ownership_witness():
    report = analyze_fixture("lock-cycle.py")

    assert any(finding["kind"] == "wait_for_cycle" for finding in report["findings"])
    cycle = report["findings"][0]
    assert cycle["confidence"] == "requires_runtime_assumptions"
    assert cycle["witness"]
    assert all(step["location"]["line"] in {7, 8, 11, 12} for step in cycle["witness"])
    assert {edge["kind"] for edge in report["graph"]["edges"]} >= {"lock_wait"}


def test_mutual_task_joins_are_structural_and_source_located():
    report = analyze_fixture("task-join-cycle.py")

    cycle = next(finding for finding in report["findings"] if finding["kind"] == "wait_for_cycle")
    assert cycle["confidence"] == "definite_structural"
    assert {step["kind"] for step in cycle["witness"]} == {"task_join"}
    assert {step["location"]["line"] for step in cycle["witness"]} == {5, 8}


def test_branch_join_cycle_requires_path_assumptions():
    report = analyze_fixture("conditional-join.py")

    cycle = next(finding for finding in report["findings"] if finding["kind"] == "wait_for_cycle")
    assert cycle["confidence"] == "requires_path_conditions"
    conditional_joins = [
        edge for edge in report["graph"]["edges"] if edge["kind"] == "task_join" and edge["conditional"]
    ]
    assert len(conditional_joins) == 1
    assert conditional_joins[0]["location"]["line"] == 6


def test_unsupported_wait_and_join_constructs_have_diagnostics():
    report = analyze_fixture("unsupported-patterns.py")

    codes = {diagnostic["code"] for diagnostic in report["diagnostics"]}
    assert "unsupported_wait" in codes
    assert "unsupported_join" in codes
    assert all(diagnostic["location"]["line"] > 0 for diagnostic in report["diagnostics"])


def test_acyclic_join_and_analysis_limits_are_bounded():
    path = PROJECT_ROOT / "fixtures" / "acyclic-join.py"
    source = path.read_text(encoding="utf-8")
    report = analyze_source(source, str(path))
    assert report["findings"] == []

    limited = analyze_source(source, str(path), AnalysisLimits(max_edges=1))
    assert len(limited["graph"]["edges"]) <= 1
    assert any(diagnostic["code"] == "edge_limit" for diagnostic in limited["diagnostics"])
