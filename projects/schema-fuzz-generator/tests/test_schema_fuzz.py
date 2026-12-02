import json
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import schema_fuzz as fuzz

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = json.loads((ROOT / "fixtures/request.schema.json").read_text())


def test_generation_is_stable_and_baseline_valid():
    a = fuzz.generate(SCHEMA, 19)
    b = fuzz.generate(SCHEMA, 19)
    assert a == b
    assert len({case["case_id"] for case in a}) == len(a)
    assert a[0]["mutation"] == "valid_baseline"
    assert fuzz.is_valid(SCHEMA, a[0]["body"])
    assert {case["mutation"] for case in a} >= {"missing_field", "numeric_boundary", "string_limit", "array_boundary", "type_substitution"}


def test_reducer_preserves_predicate_and_schema():
    initial = {"account": "long-account", "count": 5}
    reduced = fuzz.reduce_case(initial, lambda v: v.get("count", 0) >= 3, schema=SCHEMA)
    assert reduced == {"account": "xx", "count": 3}
    assert fuzz.is_valid(SCHEMA, reduced)


def test_nested_reducer_and_schema_validation():
    schema = {
        "type": "object",
        "required": ["payload"],
        "properties": {
            "payload": {
                "type": "object",
                "required": ["items"],
                "properties": {"items": {"type": "array", "minItems": 1,
                                            "items": {"type": "integer", "minimum": 0}}},
            }
        },
    }
    initial = {"payload": {"items": [9, 4]}}
    reduced = fuzz.reduce_case(initial, lambda value: value["payload"]["items"][0] >= 3, schema=schema)
    assert reduced == {"payload": {"items": [3]}}
    assert fuzz.is_valid(schema, reduced)
    with pytest.raises(fuzz.SchemaError):
        fuzz.validate_schema({"type": "integer", "enum": ["wrong"]})


def test_cli_jsonl_and_reducer(tmp_path):
    schema_path = ROOT / "fixtures/request.schema.json"
    one, two = tmp_path / "one.jsonl", tmp_path / "two.jsonl"
    cmd = [sys.executable, str(ROOT / "schema_fuzz.py"), "generate", str(schema_path), "--seed", "42"]
    subprocess.run([*cmd, "--output", str(one)], check=True)
    subprocess.run([*cmd, "--output", str(two)], check=True)
    assert one.read_bytes() == two.read_bytes()
    baseline = json.loads(one.read_text().splitlines()[0])
    cases = [json.loads(line) for line in one.read_text().splitlines()]
    body_path, reduced_path = tmp_path / "body.json", tmp_path / "reduced.json"
    body_path.write_text(json.dumps({"account": "alpha", "count": 5, "labels": ["ok"], "options": {"enabled": True}}))
    subprocess.run([sys.executable, str(ROOT / "schema_fuzz.py"), "reduce", str(body_path), "--predicate", "count >= 3", "--schema", str(schema_path), "--output", str(reduced_path)], check=True)
    reduced = json.loads(reduced_path.read_text())
    assert baseline["version"] == fuzz.VERSION and fuzz.is_valid(SCHEMA, baseline["body"])
    assert len({case["case_id"] for case in cases}) == len(cases)
    assert all(case["seed"] == 42 and case["provenance"]["ordinal"] == i
               for i, case in enumerate(cases))
    assert all(case["valid"] == fuzz.is_valid(SCHEMA, case["body"]) for case in cases)
    assert any(case["valid"] and case["mutation"] != "valid_baseline" for case in cases)
    assert any(case["mutation"] == "valid_boundary" and case["valid"] for case in cases)
    assert any(case["mutation"] in {"numeric_boundary", "string_limit", "array_boundary"} for case in cases)
    assert any(not case["valid"] for case in cases)
    assert reduced == {"account": "xx", "count": 3}


def test_generated_mutations_are_invalid_and_boolean_type_substitution_is_real():
    cases = fuzz.generate(SCHEMA, 3)
    assert all(case["valid"] == fuzz.is_valid(SCHEMA, case["body"]) for case in cases)
    boolean_schema = {"type": "object", "properties": {"flag": {"type": "boolean"}}}
    boolean_cases = fuzz.generate(boolean_schema, 0)
    substitutions = [case for case in boolean_cases if case["mutation"] == "type_substitution"]
    assert substitutions
    assert all(not fuzz.is_valid(boolean_schema, case["body"]) for case in substitutions)


def test_reducer_simplifies_nested_schema_values():
    nested_schema = {
        "type": "object",
        "required": ["settings"],
        "properties": {
            "settings": {
                "type": "object",
                "required": ["limit"],
                "properties": {"limit": {"type": "integer", "minimum": 1, "maximum": 9}},
            }
        },
    }
    initial = {"settings": {"limit": 8}}
    reduced = fuzz.reduce_case(initial, lambda value: value["settings"]["limit"] >= 4, schema=nested_schema)
    assert reduced == {"settings": {"limit": 8}}
