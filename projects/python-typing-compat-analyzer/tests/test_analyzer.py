from pathlib import Path

from python_typing_compat_analyzer import analyze
from python_typing_compat_analyzer.cli import main

BASE = Path(__file__).parents[1] / "fixtures"


def test_fixture_pair_covers_signature_and_annotation_changes():
    findings = analyze(BASE / "old", BASE / "new")
    pairs = {(f.category, f.symbol) for f in findings}
    assert ("parameter_removed", "api.fetch") in pairs
    assert ("default_required", "api.fetch") in pairs
    assert ("return_narrowed", "api.make") in pairs
    assert ("dynamic_annotation", "api.dynamic") in pairs
    assert ("alias_changed", "__init__.Client") in pairs
    assert not any(f.category == "parameter_narrowed" for f in findings)


def test_cli_json_is_deterministic_and_breaking_exit(monkeypatch, capsys):
    monkeypatch.setattr("sys.argv", ["typing-compat", str(BASE / "old"), str(BASE / "new"), "--format", "json"])
    assert main() == 1
    first = capsys.readouterr().out
    monkeypatch.setattr("sys.argv", ["typing-compat", str(BASE / "old"), str(BASE / "new"), "--format", "json"])
    assert main() == 1
    assert capsys.readouterr().out == first
