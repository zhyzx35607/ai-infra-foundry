import ast
from pathlib import Path

from typing_api_diff import compare, extract_package, normalize_type
from typing_api_diff.cli import main

ROOT = Path(__file__).parent


def test_extraction_tracks_reexports_overloads_and_normalized_annotations():
    api = extract_package(ROOT / "fixtures/before")
    assert "demo.convert" in api
    assert api["demo.parse"].overloads
    assert normalize_type(ast.parse("list[int | str]", mode="eval").body) == "list[int | str]"
    assert api["demo.convert"].parameters[1].default == "10"
    explicit = extract_package(ROOT / "fixtures/before", {"demo": ["parse"]})
    assert "demo.parse" in explicit
    assert "demo.core.convert" not in explicit


def test_comparison_classifies_parameter_return_default_and_overload_changes():
    before = extract_package(ROOT / "fixtures/before")
    after = extract_package(ROOT / "fixtures/after")
    changes = {(item.symbol, item.change) for item in compare(before, after)}
    assert ("demo.convert", "parameter_narrowed") in changes
    assert ("demo.convert", "default_changed") in changes
    assert ("demo.parse", "overload_removed") in changes
    assert ("demo.parse", "return_widened") in changes


def test_cli_json_has_deterministic_location_attribution(capsys):
    before = ROOT / "fixtures/before"
    after = ROOT / "fixtures/after"
    assert main([str(before), str(after), "--format", "json"]) == 1
    first = capsys.readouterr().out
    assert main([str(before), str(after), "--format", "json"]) == 1
    second = capsys.readouterr().out
    assert first == second
    assert '"line": 9' in first or '"line": 12' in first
    assert '"file":' in first
