"""High-signal checks for parsing bounds, merge consistency, and CLI behavior."""

import json
import shlex
import subprocess
import sys
from pathlib import Path

import pytest

from tokenizer_asset_auditor import AssetError, Limits, audit_assets, load_assets

ROOT = Path(__file__).parents[1]
FIXTURES = ROOT / "fixtures"


def test_valid_and_corrupted_assets_have_actionable_findings() -> None:
    valid = audit_assets(load_assets(FIXTURES / "valid.json"))
    assert valid["status"] == "clean"
    assert valid["asset_counts"] == {
        "tokens": 6,
        "parsed_tokens": 6,
        "merges": 3,
        "parsed_merges": 3,
        "fixtures": 0,
    }

    expected = {
        "duplicate-assets.json": {
            "ASSET_DUPLICATE_TOKEN",
            "ASSET_DUPLICATE_ID",
            "MERGE_DUPLICATE_PAIR",
        },
        "duplicate-id.json": {"ASSET_DUPLICATE_ID"},
        "malformed.json": {"INPUT_MALFORMED_RECORD"},
        "rank-collision.json": {"MERGE_RANK_COLLISION"},
        "unknown-operand.json": {"MERGE_RIGHT_UNKNOWN", "MERGE_RESULT_UNKNOWN"},
        "unknown-result.json": {"MERGE_RESULT_UNKNOWN"},
        "unreachable.json": {"MERGE_UNREACHABLE"},
    }
    for filename, codes in expected.items():
        report = audit_assets(load_assets(FIXTURES / filename))
        assert codes <= {finding["code"] for finding in report["findings"]}
        assert report["summary"]["error"] > 0

    transitive = audit_assets(load_assets(FIXTURES / "unreachable-transitive.json"))
    unreachable = [item for item in transitive["findings"] if item["code"] == "MERGE_UNREACHABLE"]
    assert any(item.get("operand") == "ab" for item in unreachable)


def test_reader_rejects_duplicate_json_keys_and_enforces_byte_and_item_limits() -> None:
    duplicate_key = FIXTURES / "duplicate-key.json"
    with pytest.raises(AssetError, match="duplicate key") as error:
        load_assets(duplicate_key)
    assert error.value.code == "INPUT_DUPLICATE_JSON_KEY"

    valid = FIXTURES / "valid.json"
    with pytest.raises(AssetError, match="exceeds") as error:
        load_assets(valid, Limits(max_file_bytes=32))
    assert error.value.code == "INPUT_LIMIT"

    with pytest.raises(AssetError, match="token count exceeds"):
        load_assets(valid, Limits(max_tokens=2))


def test_cli_json_is_stable_for_clean_and_corrupted_assets() -> None:
    command = [sys.executable, "-m", "tokenizer_asset_auditor.cli", "--json"]
    clean = command + [str(FIXTURES / "valid.json")]
    first = subprocess.run(clean, cwd=ROOT, capture_output=True, text=True, check=True)
    second = subprocess.run(clean, cwd=ROOT, capture_output=True, text=True, check=True)
    assert first.stdout == second.stdout
    assert json.loads(first.stdout)["status"] == "clean"

    corrupted = command + [str(FIXTURES / "unreachable.json")]
    failed = subprocess.run(corrupted, cwd=ROOT, capture_output=True, text=True, check=False)
    assert failed.returncode == 1
    report = json.loads(failed.stdout)
    assert "MERGE_UNREACHABLE" in {item["code"] for item in report["findings"]}
    assert report["findings"] == sorted(
        report["findings"],
        key=lambda item: (
            0 if item["severity"] == "error" else 1,
            item["code"],
            item["asset"],
            item.get("index", -1),
            json.dumps(item, ensure_ascii=False, sort_keys=True, separators=(",", ":")),
        ),
    )

    malformed = command + [str(FIXTURES / "malformed.json")]
    result = subprocess.run(malformed, cwd=ROOT, capture_output=True, text=True, check=False)
    assert result.returncode == 1
    assert "INPUT_MALFORMED_RECORD" in {
        item["code"] for item in json.loads(result.stdout)["findings"]
    }

    oversized = command + [str(FIXTURES / "oversized.json"), "--max-file-bytes", "64"]
    result = subprocess.run(oversized, cwd=ROOT, capture_output=True, text=True, check=False)
    assert result.returncode == 2
    assert "INPUT_LIMIT" in {item["code"] for item in json.loads(result.stdout)["findings"]}


def test_reference_encoder_round_trip_and_mismatch() -> None:
    encoder_script = (
        "import json, sys\n"
        "mode = sys.argv[1]\n"
        "if mode == 'overflow':\n"
        "    sys.stdout.write('x' * 512)\n"
        "else:\n"
        "    for line in sys.stdin:\n"
        "        text = json.loads(line)['text']\n"
        "        ids = {'abc': [5], 'bc': [4], 'c': [3]}.get(text, [0]) if mode == 'match' else [0]\n"
        "        print(json.dumps({'ids': ids}))\n"
    )
    command = [
        sys.executable,
        "-m",
        "tokenizer_asset_auditor.cli",
        "--json",
        str(FIXTURES / "valid.json"),
        "--fixtures",
        str(FIXTURES / "roundtrip.jsonl"),
        "--reference-encoder",
        shlex.join([sys.executable, "-c", encoder_script, "match"]),
    ]
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=True)
    report = json.loads(result.stdout)
    assert report["asset_counts"]["fixtures"] == 3
    assert report["findings"] == []

    command[-1] = shlex.join([sys.executable, "-c", encoder_script, "mismatch"])
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=False)
    report = json.loads(result.stdout)
    assert result.returncode == 1
    assert "ROUND_TRIP_MISMATCH" in {item["code"] for item in report["findings"]}

    bounded_command = command.copy()
    bounded_command[-1] = shlex.join([sys.executable, "-c", encoder_script, "overflow"])
    bounded = subprocess.run(
        bounded_command + ["--max-reference-output-bytes", "32"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    assert bounded.returncode == 2
    assert "INPUT_LIMIT" in {item["code"] for item in json.loads(bounded.stdout)["findings"]}
