import json
from pathlib import Path

from api_compat_diff.analyzer import analyze_roots, extract
from api_compat_diff.cli import main


def write(root: Path, path: str, content: str) -> None:
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content, encoding="utf-8")


def test_revision_diff_and_ast_only_extraction(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(
        before,
        "pkg/core.py",
        "from typing import overload\n@overload\ndef fetch(x: int, /, mode='fast'): ...\n@overload\ndef fetch(x: str, /, mode='fast'): ...\ndef removed(value): ...\n",
    )
    write(
        before,
        "pkg/__init__.py",
        "from .core import fetch, removed\n__all__ = ['fetch', 'removed']\n",
    )
    write(after, "pkg/core.py", "def fetch(x: int, /, mode, *, timeout): ...\n")
    write(after, "pkg/__init__.py", "from .core import fetch\n__all__ = ['fetch']\n")
    write(after, "pkg/broken.py", "def invalid(:\n")

    result = analyze_roots(before, after)
    categories = {finding["category"] for finding in result["findings"]}
    assert "symbol_removed" in categories
    assert "new_required_parameter" in categories
    assert result["parse_errors"]["after"][0]["path"] == "pkg/broken.py"
    assert result["symbols"]["before"]["pkg.fetch"]["kind"] == "re-export"
    assert (
        result["symbols"]["before"]["pkg.core.fetch"]["signature"]["overloads"][0]["parameters"][0][
            "kind"
        ]
        == "positional_only"
    )
    assert json.dumps(result, sort_keys=True) == json.dumps(
        analyze_roots(before, after), sort_keys=True
    )


def test_reexports_overloads_and_parameter_change_classification(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(
        before,
        "pkg/types.py",
        "from typing import overload\n@overload\ndef fetch(item: int, /, mode='fast'): ...\n@overload\ndef fetch(item: str, /, mode='fast'): ...\ndef fetch(item, /, mode='fast'): ...\n",
    )
    write(before, "pkg/__init__.py", "from .types import fetch\nfrom .types import *\n")
    write(after, "pkg/types.py", "def fetch(value: int, /, mode='fast', *, timeout): ...\n")
    write(after, "pkg/__init__.py", "from .types import fetch\n")

    result = analyze_roots(before, after)
    categories = {item["category"] for item in result["findings"]}
    assert "parameter_renamed" in categories
    assert "new_required_parameter" in categories
    assert result["symbols"]["before"]["pkg.fetch"]["origin"] == "pkg.types.fetch"
    assert result["symbols"]["before"]["pkg.fetch"]["signature"] is not None
    assert any(
        item["symbol"] == "pkg.fetch" and item["category"] == "new_required_parameter"
        for item in result["findings"]
    )


def test_all_augmentation_controls_exports_and_classifies_parameter_kind(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(
        before,
        "pkg/__init__.py",
        "__all__ = ['call']\n__all__ += ['extra']\ndef call(x, /): ...\ndef extra(): ...\n",
    )
    write(
        after,
        "pkg/__init__.py",
        "__all__ = ['call', 'extra']\ndef call(x): ...\ndef extra(): ...\n",
    )

    result = analyze_roots(before, after)

    assert "pkg.extra" in result["symbols"]["before"]
    assert any(
        finding["symbol"] == "pkg.call" and finding["category"] == "parameter_kind_changed"
        for finding in result["findings"]
    )


def test_syntax_errors_are_reported_without_importing_sources(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(before, "unsafe.py", "raise RuntimeError('must not execute')\ndef good(value): ...\n")
    write(after, "broken.py", "def broken(:\n")

    result = analyze_roots(before, after)
    assert "unsafe.good" in result["symbols"]["before"]
    assert result["parse_errors"]["after"][0]["path"] == "broken.py"
    assert result["parse_errors"]["after"][0]["line"] == 1


def test_extraction_records_signature_metadata_and_additions(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(
        before,
        "api.py",
        "@decorate\ndef call(value: int = 3, *, flag: bool = False) -> str: ...\n",
    )
    write(
        after,
        "api.py",
        "@decorate\ndef call(value: int = 3, *, flag: bool = False) -> str: ...\ndef added(): ...\n",
    )

    snapshot = extract(before)
    call = snapshot.symbols["api.call"]
    assert call.signature["parameters"][0] == {
        "name": "value",
        "kind": "positional_or_keyword",
        "annotation": "Name(id='int', ctx=Load())",
        "default": "Constant(value=3)",
    }
    assert call.decorators == ["Name(id='decorate', ctx=Load())"]
    assert call.signature["returns"] == "Name(id='str', ctx=Load())"

    result = analyze_roots(before, after)
    assert [(item["symbol"], item["category"]) for item in result["findings"]] == [
        ("api.added", "symbol_added")
    ]


def test_cli_emits_deterministic_json_and_reports_parse_errors(
    tmp_path: Path, monkeypatch, capsys
) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(before, "api.py", "def stable(): ...\n")
    write(after, "broken.py", "def broken(:\n")
    monkeypatch.setattr("sys.argv", ["python-api-compat-diff", str(before), str(after)])

    assert main() == 0
    first = capsys.readouterr().out
    assert first.endswith("\n")
    assert json.loads(first)["parse_errors"]["after"][0]["path"] == "broken.py"

    assert main() == 0
    assert capsys.readouterr().out == first
