from pathlib import Path

from resource_ownership_analyzer import analyze_paths

FIXTURE = Path(__file__).parent / "fixtures" / "lifetimes.py"


def test_paths_context_exception_return_and_transfer():
    report = analyze_paths([FIXTURE], summaries={"consume": {"transfer_arg": 0}})
    leaks = [item for item in report["diagnostics"] if item["kind"] == "leak"]
    assert {item["location"]["line"] for item in leaks} >= {15}
    assert any(item["kind"] == "ownership_escape" and item["location"]["line"] == 9
               for item in report["diagnostics"])
    assert not any(item["location"]["line"] == 21 for item in report["diagnostics"])
    assert all(item["trace"] for item in leaks)
    assert not any(item["location"]["line"] == 2 for item in report["diagnostics"])
    assert report["cfgs"]


def test_results_are_deterministic_and_limits_are_reported():
    first = analyze_paths([FIXTURE], max_paths=1)
    second = analyze_paths([FIXTURE], max_paths=1)
    assert first == second
    assert first["truncations"]
