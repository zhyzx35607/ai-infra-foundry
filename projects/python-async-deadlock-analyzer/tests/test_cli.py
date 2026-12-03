import json
import sys
from pathlib import Path

from async_deadlock.cli import main

PROJECT_ROOT = Path(__file__).parents[1]


def run_cli(monkeypatch, capsys, *paths: Path) -> str:
    monkeypatch.setattr(sys, "argv", ["async-deadlock", *(str(path) for path in paths)])
    main()
    return capsys.readouterr().out


def test_cli_emits_stable_json_for_positive_and_negative_inputs(monkeypatch, capsys):
    positive = PROJECT_ROOT / "fixtures" / "task-join-cycle.py"
    negative = PROJECT_ROOT / "fixtures" / "acyclic-join.py"

    first = run_cli(monkeypatch, capsys, positive, negative)
    second = run_cli(monkeypatch, capsys, positive, negative)
    report = json.loads(first)

    assert first == second
    results = {Path(item["file"]).name: item for item in report["results"]}
    cycle = next(item for item in results[positive.name]["findings"] if item["kind"] == "wait_for_cycle")
    assert {step["location"]["line"] for step in cycle["witness"]} == {5, 8}
    assert results[negative.name]["findings"] == []

    directory_first = run_cli(monkeypatch, capsys, PROJECT_ROOT / "fixtures")
    directory_second = run_cli(monkeypatch, capsys, PROJECT_ROOT / "fixtures")
    assert directory_first == directory_second
    directory_results = json.loads(directory_first)["results"]
    assert [Path(item["file"]).name for item in directory_results] == sorted(
        path.name for path in (PROJECT_ROOT / "fixtures").glob("*.py")
    )
