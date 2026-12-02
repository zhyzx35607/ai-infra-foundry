import json
from pathlib import Path

from api_compat_diff.analyzer import analyze_roots


def write(root: Path, path: str, content: str) -> None:
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content, encoding="utf-8")


def test_revision_diff_and_ast_only_extraction(tmp_path: Path) -> None:
    before, after = tmp_path / "before", tmp_path / "after"
    write(before, "pkg/core.py", "from typing import overload\n@overload\ndef fetch(x: int, /, mode='fast'): ...\n@overload\ndef fetch(x: str, /, mode='fast'): ...\ndef removed(value): ...\n")
    write(before, "pkg/__init__.py", "from .core import fetch, removed\n__all__ = ['fetch', 'removed']\n")
    write(after, "pkg/core.py", "def fetch(x: int, /, mode, *, timeout): ...\n")
    write(after, "pkg/__init__.py", "from .core import fetch\n__all__ = ['fetch']\n")
    write(after, "pkg/broken.py", "def invalid(:\n")

    result = analyze_roots(before, after)
    categories = {finding["category"] for finding in result["findings"]}
    assert "symbol_removed" in categories
    assert "new_required_parameter" in categories
    assert result["parse_errors"]["after"][0]["path"] == "pkg/broken.py"
    assert result["symbols"]["before"]["pkg.fetch"]["kind"] == "re-export"
    assert result["symbols"]["before"]["pkg.core.fetch"]["signature"]["overloads"][0]["parameters"][0]["kind"] == "positional_only"
    assert json.dumps(result, sort_keys=True) == json.dumps(analyze_roots(before, after), sort_keys=True)
