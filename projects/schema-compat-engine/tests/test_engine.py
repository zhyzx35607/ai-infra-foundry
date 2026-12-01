import json
import subprocess
import sys
from pathlib import Path

import pytest

from schema_compat_engine import SchemaError, compare


def test_directional_type_enum_and_requiredness():
    old = {"type": "object", "properties": {"count": {"type": "integer", "enum": [1, 2]}}, "required": ["count"]}
    widened = {"type": "object", "properties": {"count": {"type": "number", "enum": [1, 2, 3]}}, "required": ["count"]}
    result = compare(old, widened)
    assert not result.backward_compatible
    assert result.forward_compatible
    assert {d.rule for d in result.diagnostics} == {"TYPE_WIDENED", "ENUM_EXPANDED"}

    enum_narrow = compare({"type": "string", "enum": ["a", "b"]}, {"type": "string", "enum": ["a"]})
    assert enum_narrow.backward_compatible and not enum_narrow.forward_compatible

    required = compare({"type": "object", "properties": {"x": {"type": "string"}}},
                       {"type": "object", "properties": {"x": {"type": "string"}}, "required": ["x"]})
    assert required.backward_compatible and not required.forward_compatible
    assert required.diagnostics[0].rule == "FIELD_BECAME_REQUIRED"


def test_added_removed_and_additional_properties():
    old = {"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": False}
    new = {"type": "object", "properties": {"b": {"type": "string"}}}
    result = compare(old, new)
    assert [d.rule for d in result.diagnostics] == ["ADDITIONAL_PROPERTIES_ALLOWED", "FIELD_ADDED"]


def test_diagnostic_order_is_stable_and_paths_escape_pointer_tokens():
    old = {"type": "object", "properties": {"z/x": {"type": "string"}, "a~b": {"type": "string"}}}
    new = {"type": "object", "properties": {"z/x": {"type": "integer"}, "a~b": {"type": "integer"}}}
    first = compare(old, new).to_dict()
    second = compare(old, new).to_dict()
    assert first == second
    assert [d["path"] for d in first["diagnostics"]] == ["/properties/a~0b/type", "/properties/a~0b/type", "/properties/z~1x/type", "/properties/z~1x/type"]


def test_rejects_unsupported_and_deep_schemas():
    with pytest.raises(SchemaError):
        compare({"type": "string", "pattern": "x"}, {"type": "string"})
    schema = {"type": "string"}
    for _ in range(66):
        schema = {"properties": {"nested": schema}}
    with pytest.raises(SchemaError):
        compare(schema, schema)


def test_structured_enum_values_are_supported():
    result = compare({"enum": [{"x": 1}]}, {"enum": [{"x": 1}, {"x": 2}]})
    assert [diagnostic.rule for diagnostic in result.diagnostics] == ["ENUM_EXPANDED"]


def test_cli_json_and_configured_nonzero(tmp_path: Path):
    base = Path(__file__).parents[1]
    old_file, new_file = tmp_path / "old.json", tmp_path / "new.json"
    old_file.write_text(json.dumps({"type": "string"}), encoding="utf-8")
    new_file.write_text(json.dumps({"type": "integer"}), encoding="utf-8")
    proc = subprocess.run([sys.executable, "-m", "schema_compat_engine", str(old_file), str(new_file)], cwd=base, text=True, capture_output=True)
    assert proc.returncode == 1
    assert json.loads(proc.stdout)["diagnostics"]
