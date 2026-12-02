"""Behavioral checks for semantic compatibility and bounded CLI behavior."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

from tokenizer_vocab_auditor import Limits, VocabularyError, audit, load_vocabulary

ROOT = Path(__file__).parents[1]
FIXTURES = ROOT / "fixtures"


def load(name: str) -> dict:
    return load_vocabulary(FIXTURES / name)


def test_compatible_and_normalization_findings() -> None:
    report = audit(load("compatible-old.json"), load("compatible-new.json"))
    assert report["compatibility"] == "compatible"
    assert report["findings"] == []

    report = audit(load("normalization-old.json"), load("normalization-new.json"))
    assert report["compatibility"] == "breaking"
    assert [item["category"] for item in report["findings"]] == ["normalization_changed"]

    report = audit(load("breaking-old.json"), load("breaking-new.json"))
    assert report["compatibility"] == "breaking"
    assert {item["category"] for item in report["findings"]} >= {
        "id_reassignment", "token_removed", "token_added", "special_tokens_changed"
    }


def test_semantic_changes_and_missing_metadata_are_explicit(tmp_path: Path) -> None:
    old = load("compatible-old.json")
    new = {
        "format_version": 1,
        "tokens": [{"token": "a", "id": 9}, {"token": "new", "id": 3}],
        "merges": [{"left": "a", "right": "b", "rank": 4}],
    }
    path = tmp_path / "new.json"
    path.write_text(json.dumps(new), encoding="utf-8")
    report = audit(old, load_vocabulary(path))
    categories = {finding["category"] for finding in report["findings"]}
    assert {"id_reassignment", "token_removed", "token_added", "merge_rank_changed",
            "normalization_unknown", "special_tokens_unknown"} <= categories
    assert report["compatibility"] == "breaking"


def test_malformed_and_excessive_vocabularies_are_rejected() -> None:
    with pytest.raises(VocabularyError, match="duplicate token"):
        load("malformed.json")
    with pytest.raises(VocabularyError, match="token count exceeds limit"):
        load_vocabulary(FIXTURES / "compatible-old.json", Limits(max_tokens=2))


def test_cli_output_is_stable_and_limit_rejection_is_bounded() -> None:
    command = [sys.executable, "-m", "tokenizer_vocab_auditor.cli", "--json",
               str(FIXTURES / "compatible-old.json"), str(FIXTURES / "compatible-new.json")]
    first = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=True)
    second = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=True)
    assert first.stdout == second.stdout
    assert json.loads(first.stdout)["compatibility"] == "compatible"

    bounded = subprocess.run(command[:3] + ["--max-tokens", "2"] + command[3:],
                             cwd=ROOT, capture_output=True, text=True, check=False)
    assert bounded.returncode == 2
    assert "token count exceeds limit 2" in bounded.stderr
