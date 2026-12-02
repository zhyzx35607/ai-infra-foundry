import json
import subprocess
import sys
from pathlib import Path

import pytest

from bytecode_auditor import AuditError, analyze, parse_document

ROOT = Path(__file__).parents[1]


def test_valid_branch_graph_and_stack_merge():
    result = analyze(parse_document(ROOT / "fixtures/valid_branch.json"))
    assert [item["offset"] for item in result["instructions"]] == [0, 2, 4, 6, 8, 10]
    assert [block["start"] for block in result["blocks"]] == [0, 4, 8, 10]
    assert result["blocks"][0]["successors"] == [4, 8]
    assert result["diagnostics"] == []


@pytest.mark.parametrize("name, phrase", [
    ("malformed_constant.json", "constant index"),
    ("invalid_jump.json", "invalid jump target"),
    ("unsupported_opcode.json", "unsupported opcode"),
    ("truncated.json", "truncated stream"),
])
def test_rejects_invalid_streams(name, phrase):
    with pytest.raises(AuditError, match=phrase):
        analyze(parse_document(ROOT / "fixtures" / name))


def test_cli_outputs_deterministic_json_and_gracefully_rejects():
    command = [sys.executable, "-m", "bytecode_auditor", str(ROOT / "fixtures/valid_branch.json")]
    env = {**__import__("os").environ, "PYTHONPATH": str(ROOT / "src")}
    first = subprocess.run(command, capture_output=True, text=True, env=env, check=True)
    second = subprocess.run(command, capture_output=True, text=True, env=env, check=True)
    assert json.loads(first.stdout) == json.loads(second.stdout)
    bad = subprocess.run([*command[:-1], str(ROOT / "fixtures/unsupported_opcode.json")],
                         capture_output=True, text=True, env=env)
    assert bad.returncode == 2
    assert "unsupported opcode" in json.loads(bad.stderr)["error"]
