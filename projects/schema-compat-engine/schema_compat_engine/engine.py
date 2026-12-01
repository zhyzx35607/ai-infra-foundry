"""Directional compatibility for a deliberately bounded JSON Schema subset."""

from __future__ import annotations

from dataclasses import asdict, dataclass
import json
from typing import Any

TYPES = {"null", "boolean", "object", "array", "number", "integer", "string"}
MAX_DEPTH = 64


class SchemaError(ValueError):
    """A schema uses malformed or unsupported constructs."""


@dataclass(frozen=True)
class Diagnostic:
    path: str
    severity: str
    rule: str
    direction: str
    message: str


@dataclass(frozen=True)
class Analysis:
    backward_compatible: bool
    forward_compatible: bool
    diagnostics: tuple[Diagnostic, ...]

    def to_dict(self) -> dict[str, Any]:
        return {
            "backward_compatible": self.backward_compatible,
            "forward_compatible": self.forward_compatible,
            "diagnostics": [asdict(item) for item in self.diagnostics],
        }


def _pointer(parts: tuple[str, ...]) -> str:
    return "" if not parts else "/" + "/".join(p.replace("~", "~0").replace("/", "~1") for p in parts)


def _types(schema: dict[str, Any]) -> frozenset[str]:
    value = schema.get("type")
    if value is None:
        inferred = set()
        for key, typ in (("properties", "object"), ("items", "array"), ("enum", None)):
            if key in schema and typ:
                inferred.add(typ)
        return frozenset(inferred or TYPES)
    values = value if isinstance(value, list) else [value]
    if not values or any(not isinstance(t, str) or t not in TYPES for t in values):
        raise SchemaError("type must be a supported JSON Schema type or non-empty type array")
    return frozenset(values)


def _validate(schema: Any, depth: int = 0) -> None:
    if depth > MAX_DEPTH:
        raise SchemaError(f"schema exceeds maximum nesting depth {MAX_DEPTH}")
    if not isinstance(schema, dict):
        raise SchemaError("each schema node must be an object")
    allowed = {"$schema", "$id", "title", "description", "type", "properties", "required", "enum", "additionalProperties", "items", "oneOf", "anyOf", "allOf"}
    unknown = set(schema) - allowed
    if unknown:
        raise SchemaError(f"unsupported schema keyword(s): {', '.join(sorted(unknown))}")
    _types(schema)
    if "properties" in schema:
        props = schema["properties"]
        if not isinstance(props, dict) or any(not isinstance(k, str) for k in props):
            raise SchemaError("properties must be an object keyed by property name")
        for child in props.values():
            _validate(child, depth + 1)
    if "required" in schema and (not isinstance(schema["required"], list) or any(not isinstance(x, str) for x in schema["required"]) or len(set(schema["required"])) != len(schema["required"])):
        raise SchemaError("required must be an array of unique strings")
    if "enum" in schema and (not isinstance(schema["enum"], list) or not schema["enum"]):
        raise SchemaError("enum must be a non-empty array")
    if "additionalProperties" in schema and not isinstance(schema["additionalProperties"], (bool, dict)):
        raise SchemaError("additionalProperties must be a boolean or schema")
    if isinstance(schema.get("additionalProperties"), dict):
        _validate(schema["additionalProperties"], depth + 1)
    if "items" in schema:
        _validate(schema["items"], depth + 1)
    for keyword in ("oneOf", "anyOf", "allOf"):
        if keyword in schema:
            choices = schema[keyword]
            if not isinstance(choices, list) or not choices:
                raise SchemaError(f"{keyword} must be a non-empty array")
            for child in choices:
                _validate(child, depth + 1)


def _is_subset(left: frozenset[str], right: frozenset[str]) -> bool:
    return all(t in right or (t == "integer" and "number" in right) for t in left)


def _value_matches(value: Any, types: frozenset[str]) -> bool:
    if "null" in types and value is None:
        return True
    if "boolean" in types and isinstance(value, bool):
        return True
    if "integer" in types and isinstance(value, int) and not isinstance(value, bool):
        return True
    if "number" in types and isinstance(value, (int, float)) and not isinstance(value, bool):
        return True
    if "string" in types and isinstance(value, str):
        return True
    if "array" in types and isinstance(value, list):
        return True
    if "object" in types and isinstance(value, dict):
        return True
    return False


def _enum_set(values: list[Any]) -> set[str]:
    return {json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False) for value in values}


def compare(old: dict[str, Any], new: dict[str, Any]) -> Analysis:
    """Compare schemas for old-reader/new-writer and new-reader/old-writer safety.

    Backward compatibility asks whether new data remains acceptable to old readers.
    Forward compatibility asks whether old data remains acceptable to new readers.
    """
    _validate(old)
    _validate(new)
    diagnostics: list[Diagnostic] = []

    def emit(path: tuple[str, ...], rule: str, direction: str, message: str) -> None:
        diagnostics.append(Diagnostic(_pointer(path), "error", rule, direction, message))

    def walk(before: dict[str, Any], after: dict[str, Any], path: tuple[str, ...]) -> None:
        old_types, new_types = _types(before), _types(after)
        if not _is_subset(new_types, old_types):
            emit(path + ("type",), "TYPE_WIDENED", "backward", "New schema permits values rejected by old readers")
        if not _is_subset(old_types, new_types):
            emit(path + ("type",), "TYPE_NARROWED", "forward", "New schema rejects values accepted by old readers")

        old_enum, new_enum = before.get("enum"), after.get("enum")
        if old_enum is not None and new_enum is not None:
            old_enum = [value for value in old_enum if _value_matches(value, old_types)]
            new_enum = [value for value in new_enum if _value_matches(value, new_types)]
        if old_enum is not None or new_enum is not None:
            old_values = _enum_set(old_enum) if old_enum is not None else None
            new_values = _enum_set(new_enum) if new_enum is not None else None
            if old_values is not None and (new_values is None or not new_values <= old_values):
                emit(path + ("enum",), "ENUM_EXPANDED", "backward", "New schema permits enum values rejected by old readers")
            if new_values is not None and (old_values is None or not old_values <= new_values):
                emit(path + ("enum",), "ENUM_NARROWED", "forward", "New schema rejects enum values accepted by old readers")

        old_props = before.get("properties", {})
        new_props = after.get("properties", {})
        old_req = set(before.get("required", []))
        new_req = set(after.get("required", []))
        for name in sorted(new_req - old_req):
            emit(path + ("required", name), "FIELD_BECAME_REQUIRED", "forward", "New reader requires a field absent from some old data")
        for name in sorted(old_req - new_req):
            emit(path + ("required", name), "FIELD_BECAME_OPTIONAL", "backward", "New writer may omit a field required by old readers")
        for name in sorted(set(old_props) | set(new_props)):
            child_path = path + ("properties", name)
            if name not in old_props:
                if before.get("additionalProperties", True) is False:
                    emit(child_path, "FIELD_ADDED", "backward", "Old reader rejects the newly added field")
                continue
            if name not in new_props:
                if after.get("additionalProperties", True) is False:
                    emit(child_path, "FIELD_REMOVED", "forward", "New reader rejects old data containing this field")
                continue
            walk(old_props[name], new_props[name], child_path)

        old_add = before.get("additionalProperties", True)
        new_add = after.get("additionalProperties", True)
        if old_add is not False and new_add is False:
            emit(path + ("additionalProperties",), "ADDITIONAL_PROPERTIES_RESTRICTED", "forward", "New reader rejects unknown fields accepted by old schema")
        elif old_add is False and new_add is not False:
            emit(path + ("additionalProperties",), "ADDITIONAL_PROPERTIES_ALLOWED", "backward", "New writer may emit unknown fields rejected by old schema")

    walk(old, new, ())
    rule_order = {"ADDITIONAL_PROPERTIES_ALLOWED": 0, "FIELD_ADDED": 1, "FIELD_REMOVED": 2}
    diagnostics.sort(key=lambda d: (d.path, rule_order.get(d.rule, 10), d.direction, d.rule, d.message))
    backward = not any(d.direction == "backward" for d in diagnostics)
    forward = not any(d.direction == "forward" for d in diagnostics)
    return Analysis(backward, forward, tuple(diagnostics))
