#!/usr/bin/env python3
"""Deterministic, schema-guided JSON request body case generation."""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import math
import random
import sys
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

VERSION = 1
SUPPORTED = {"type", "properties", "required", "items", "minItems", "maxItems",
             "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum",
             "minLength", "maxLength", "enum", "const", "additionalProperties"}


class SchemaError(ValueError):
    """Raised for unsupported or malformed schema input."""


def validate_schema(schema: Any, path: str = "$", *, root: bool = True) -> None:
    if not isinstance(schema, dict):
        raise SchemaError(f"{path}: schema must be an object")
    unsupported = set(schema) - SUPPORTED
    if unsupported:
        raise SchemaError(f"{path}: unsupported keywords: {', '.join(sorted(unsupported))}")
    kind = schema.get("type")
    if kind not in {"object", "array", "string", "integer", "number", "boolean", "null"}:
        raise SchemaError(f"{path}: unsupported or missing type")
    if "enum" in schema and (not isinstance(schema["enum"], list) or not schema["enum"]):
        raise SchemaError(f"{path}: enum must be a non-empty array")
    if "enum" in schema and any(not _matches_type(kind, value) for value in schema["enum"]):
        raise SchemaError(f"{path}: enum values must match the declared type")
    if "const" in schema:
        if not _matches_type(kind, schema["const"]):
            raise SchemaError(f"{path}: const does not match type")
        if "enum" in schema and schema["const"] not in schema["enum"]:
            raise SchemaError(f"{path}: const is not in enum")
        return
    if kind == "object":
        props = schema.get("properties", {})
        required = schema.get("required", [])
        if not isinstance(props, dict) or not isinstance(required, list) or any(not isinstance(k, str) for k in required):
            raise SchemaError(f"{path}: properties must be an object and required an array of strings")
        if set(required) - set(props):
            raise SchemaError(f"{path}: required keys must exist in properties")
        if schema.get("additionalProperties", False) is not False:
            raise SchemaError(f"{path}: additionalProperties must be false or omitted")
        for key, sub in props.items():
            validate_schema(sub, f"{path}.{key}", root=False)
    elif kind == "array":
        if "items" not in schema:
            raise SchemaError(f"{path}: array requires items")
        validate_schema(schema["items"], f"{path}[]", root=False)
        _check_bounds(schema, path, "minItems", "maxItems")
    elif kind == "string":
        _check_bounds(schema, path, "minLength", "maxLength")
    elif kind in {"integer", "number"}:
        for key in ("minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"):
            if key in schema and (isinstance(schema[key], bool) or not isinstance(schema[key], (int, float))):
                raise SchemaError(f"{path}: {key} must be numeric")
        lo = schema.get("exclusiveMinimum", schema.get("minimum"))
        hi = schema.get("exclusiveMaximum", schema.get("maximum"))
        if lo is not None and hi is not None and lo > hi:
            raise SchemaError(f"{path}: lower bound exceeds upper bound")
        _number_bounds(schema, kind == "integer")


def _matches_type(kind: str, value: Any) -> bool:
    if kind == "object":
        return isinstance(value, dict)
    if kind == "array":
        return isinstance(value, list)
    if kind == "string":
        return isinstance(value, str)
    if kind == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if kind == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if kind == "boolean":
        return isinstance(value, bool)
    return value is None


def _check_bounds(schema: dict[str, Any], path: str, low: str, high: str) -> None:
    for key in (low, high):
        if key in schema and (isinstance(schema[key], bool) or not isinstance(schema[key], int) or schema[key] < 0):
            raise SchemaError(f"{path}: {key} must be a non-negative integer")
    if low in schema and high in schema and schema[low] > schema[high]:
        raise SchemaError(f"{path}: {low} exceeds {high}")


def _number_bounds(s: dict[str, Any], integer: bool) -> tuple[int | float | None, int | float | None]:
    lo = s.get("minimum")
    hi = s.get("maximum")
    if "exclusiveMinimum" in s:
        lo = s["exclusiveMinimum"] + (1 if integer else max(abs(s["exclusiveMinimum"]), 1) * 1e-9)
    if "exclusiveMaximum" in s:
        hi = s["exclusiveMaximum"] - (1 if integer else max(abs(s["exclusiveMaximum"]), 1) * 1e-9)
    if integer:
        lo = math.ceil(lo) if lo is not None else None
        hi = math.floor(hi) if hi is not None else None
    if lo is not None and hi is not None and lo > hi:
        raise SchemaError("numeric bounds contain no representable value")
    return lo, hi


def _valid_value(s: dict[str, Any], rng: random.Random, depth: int = 0) -> Any:
    if depth > 64:
        raise SchemaError("schema nesting exceeds 64 levels")
    if "const" in s:
        return s["const"]
    if "enum" in s:
        return rng.choice(s["enum"])
    kind = s["type"]
    if kind == "object":
        return {k: _valid_value(v, rng, depth + 1) for k, v in s.get("properties", {}).items()}
    if kind == "array":
        n = s.get("minItems", 0)
        return [_valid_value(s["items"], rng, depth + 1) for _ in range(n)]
    if kind == "string":
        n = s.get("minLength", 0)
        if "enum" in s:
            return rng.choice(s["enum"])
        return "x" * n
    if kind in {"integer", "number"}:
        lo, hi = _number_bounds(s, kind == "integer")
        value = lo if lo is not None else hi if hi is not None else 0
        if "number" == kind and isinstance(value, int):
            return float(value)
        return value
    return {"boolean": False, "null": None}[kind]


def _mutations(s: dict[str, Any], value: Any, path: str = "$", depth: int = 0) -> Iterator[tuple[str, str, Any]]:
    """Yield (category, path, mutated document) in stable schema order."""
    if depth > 64 or "const" in s or "enum" in s:
        return
    kind = s["type"]
    if kind == "object" and isinstance(value, dict):
        for key, child in s.get("properties", {}).items():
            if key in value:
                out = dict(value)
                del out[key]
                if key in s.get("required", []):
                    yield "missing_field", f"{path}.{key}", out
                for cat, subpath, changed in _mutations(child, value[key], f"{path}.{key}", depth + 1):
                    out = dict(value)
                    out[key] = changed
                    yield cat, subpath, out
    elif kind == "string":
        lo, hi = s.get("minLength", 0), s.get("maxLength")
        yield "type_substitution", path, 7
        if hi is not None:
            yield "string_limit", path, "x" * (hi + 1)
        if lo:
            yield "string_limit", path, "x" * (lo - 1)
    elif kind in {"integer", "number"}:
        integer = kind == "integer"
        lo, hi = _number_bounds(s, integer)
        raw_lo = s.get("minimum", s.get("exclusiveMinimum"))
        raw_hi = s.get("maximum", s.get("exclusiveMaximum"))
        if raw_lo is not None:
            if "exclusiveMinimum" not in s and not integer:
                yield "numeric_boundary", path, lo
            if "minimum" in s or integer:
                yield "numeric_boundary", path, math.floor(raw_lo) - 1
            else:
                yield "numeric_boundary", path, raw_lo
        if raw_hi is not None:
            if "exclusiveMaximum" not in s and not integer:
                yield "numeric_boundary", path, hi
            if "maximum" in s or integer:
                yield "numeric_boundary", path, math.ceil(raw_hi) + 1
            else:
                yield "numeric_boundary", path, raw_hi
        yield "type_substitution", path, "invalid"
    elif kind == "boolean":
        yield "type_substitution", path, "false"
        yield "type_substitution", path, "true"
        yield "type_substitution", path, 1
    elif kind == "null":
        yield "type_substitution", path, "null"
    elif kind == "array":
        lo, hi = s.get("minItems", 0), s.get("maxItems")
        yield "array_boundary", path, []
        if hi is not None:
            yield "array_boundary", path, [_valid_value(s["items"], random.Random(0), depth + 1) for _ in range(hi + 1)]
        if lo:
            yield "array_boundary", path, [_valid_value(s["items"], random.Random(0), depth + 1) for _ in range(lo - 1)]
        if value:
            for cat, subpath, changed in _mutations(s["items"], value[0], f"{path}[0]", depth + 1):
                yield cat, subpath, [changed, *value[1:]]


def _valid_boundaries(s: dict[str, Any], value: Any, path: str = "$", depth: int = 0) -> Iterator[tuple[str, str, Any]]:
    """Yield valid boundary replacements while preserving the rest of the document."""
    if depth > 64 or "const" in s or "enum" in s:
        return
    kind = s["type"]
    if kind == "object" and isinstance(value, dict):
        for key, child in s.get("properties", {}).items():
            if key in value:
                for category, subpath, changed in _valid_boundaries(child, value[key], f"{path}.{key}", depth + 1):
                    yield category, subpath, {**value, key: changed}
    elif kind == "array" and isinstance(value, list):
        item = _valid_value(s["items"], random.Random(0), depth + 1)
        lengths = [s.get("minItems", 0)]
        if "maxItems" in s:
            lengths.append(s["maxItems"])
        for length in dict.fromkeys(lengths):
            yield "valid_boundary", path, [item for _ in range(length)]
        for index, child_value in enumerate(value):
            for category, subpath, changed in _valid_boundaries(s["items"], child_value, f"{path}[{index}]", depth + 1):
                yield category, subpath, value[:index] + [changed] + value[index + 1:]
    elif kind == "string":
        for length in dict.fromkeys([s.get("minLength", 0), *([s["maxLength"]] if "maxLength" in s else [])]):
            yield "valid_boundary", path, "x" * length
    elif kind in {"integer", "number"}:
        low, high = _number_bounds(s, kind == "integer")
        for boundary in dict.fromkeys(v for v in (low, high) if v is not None):
            yield "valid_boundary", path, boundary


def generate(schema: dict[str, Any], seed: int) -> list[dict[str, Any]]:
    validate_schema(schema)
    rng = random.Random(seed)
    base = _valid_value(schema, rng)
    candidates: list[tuple[str, str, Any]] = [("valid_baseline", "$", base)]
    candidates.extend(_valid_boundaries(schema, base))
    candidates.extend(_mutations(schema, base))
    records = []
    seen: set[str] = set()
    for index, (mutation, path, body) in enumerate(candidates):
        canonical = json.dumps(body, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        digest = hashlib.sha256(f"{VERSION}\0{seed}\0{index}\0{mutation}\0{path}\0{canonical}".encode()).hexdigest()[:20]
        if digest in seen:
            continue
        seen.add(digest)
        records.append({"version": VERSION, "case_id": digest, "seed": seed,
                        "valid": is_valid(schema, body), "mutation": mutation, "path": path,
                        "provenance": {"parent": "valid_baseline" if index else None,
                                       "operation": mutation, "path": path, "ordinal": index},
                        "body": body})
    return records


def is_valid(schema: dict[str, Any], value: Any) -> bool:
    """Validate values against the supported schema subset."""
    if "const" in schema and value != schema["const"]:
        return False
    if "enum" in schema and value not in schema["enum"]:
        return False
    kind = schema["type"]
    if not _matches_type(kind, value):
        return False
    if kind == "object":
        if not isinstance(value, dict) or any(k not in value for k in schema.get("required", [])):
            return False
        props = schema.get("properties", {})
        return all(k in props and is_valid(props[k], v) for k, v in value.items())
    if kind == "array":
        if not isinstance(value, list) or len(value) < schema.get("minItems", 0) or ("maxItems" in schema and len(value) > schema["maxItems"]):
            return False
        return all(is_valid(schema["items"], v) for v in value)
    if kind == "string":
        return isinstance(value, str) and len(value) >= schema.get("minLength", 0) and ("maxLength" not in schema or len(value) <= schema["maxLength"])
    if kind in {"integer", "number"}:
        if isinstance(value, bool) or not isinstance(value, (int, float)) or (kind == "integer" and not isinstance(value, int)):
            return False
        return (("minimum" not in schema or value >= schema["minimum"]) and ("maximum" not in schema or value <= schema["maximum"])
                and ("exclusiveMinimum" not in schema or value > schema["exclusiveMinimum"])
                and ("exclusiveMaximum" not in schema or value < schema["exclusiveMaximum"]))
    if kind == "boolean":
        return isinstance(value, bool)
    if kind == "null":
        return value is None
    return False


def reduce_case(value: Any, predicate: Callable[[Any], bool], *, schema: dict[str, Any] | None = None) -> Any:
    """Greedily remove object members and simplify values while predicate holds."""
    current = json.loads(json.dumps(value))
    if schema is not None:
        validate_schema(schema)
    if not predicate(current):
        raise ValueError("predicate does not hold for initial value")

    def attempt(candidate: Any) -> bool:
        nonlocal current
        if schema is not None and not is_valid(schema, candidate):
            return False
        if predicate(candidate):
            current = candidate
            return True
        return False

    changed = True
    while changed:
        changed = False
        if schema is None and isinstance(current, dict):
            for key in list(current):
                candidate = dict(current)
                del candidate[key]
                if attempt(candidate):
                    changed = True
                    break
        elif schema is None and isinstance(current, list):
            for index in range(len(current)):
                candidate = current[:index] + current[index + 1:]
                if attempt(candidate):
                    changed = True
                    break
        if changed:
            continue
        if schema is None:
            for path, candidate in _simplifications(current):
                if attempt(candidate):
                    changed = True
                    break
        else:
            for candidate in _schema_reductions(current, schema):
                if attempt(candidate):
                    changed = True
                    break
    return current


def _schema_reductions(value: Any, schema: dict[str, Any]) -> Iterator[Any]:
    """Yield schema-valid nested shrink candidates in deterministic order."""
    if schema["type"] == "object" and isinstance(value, dict):
        for key, child_schema in schema.get("properties", {}).items():
            if key not in value:
                continue
            for _, candidate in _schema_simplifications(value, child_schema, key):
                yield candidate
            for nested in _schema_reductions(value[key], child_schema):
                yield {**value, key: nested}
            if key not in schema.get("required", []):
                candidate = dict(value)
                del candidate[key]
                yield candidate
    elif schema["type"] == "array" and isinstance(value, list):
        minimum = schema.get("minItems", 0)
        if len(value) > minimum:
            yield value[:minimum]
        for index, item in enumerate(value):
            for nested in _schema_reductions(item, schema["items"]):
                yield value[:index] + [nested] + value[index + 1:]
            for _, candidate in _schema_simplifications(value, schema["items"], "", (index,)):
                yield candidate


def _schema_simplifications(root: Any, schema: dict[str, Any], key: str | int, path: tuple[Any, ...] = ()) -> Iterator[tuple[str, Any]]:
    """Propose schema-valid shrink operations at the selected child path."""
    value = root
    full_path = (() if key == "" else (key,)) + path
    for part in full_path:
        value = value[part]
    kind = schema["type"]
    proposals: list[Any] = []
    if kind == "string":
        minimum = schema.get("minLength", 0)
        proposals = ["x" * minimum] if len(value) > minimum else []
    elif kind in {"integer", "number"}:
        low, high = _number_bounds(schema, kind == "integer")
        target = max(low, 3) if low is not None and high is not None and low <= 3 <= high else (low if low is not None else (0 if high is None or high >= 0 else high))
        proposals = [target] if value != target else []
    elif kind == "array":
        proposals = [value[:schema.get("minItems", 0)]]
        for i, item in enumerate(value):
            child_schema = schema["items"]
            child_value = _valid_value(child_schema, random.Random(0))
            if child_schema["type"] in {"integer", "number"}:
                low, high = _number_bounds(child_schema, child_schema["type"] == "integer")
                child_value = max(low, 3) if low is not None and (high is None or low <= 3 <= high) else (low if low is not None else (0 if high is None or high >= 0 else high))
            elif child_schema["type"] == "string":
                child_value = "x" * child_schema.get("minLength", 0)
            if child_value != item:
                yield ".".join(map(str, full_path + (i,))), _set_path(root, full_path + (i,), child_value)
    elif kind == "object":
        for child_key, child_schema in schema.get("properties", {}).items():
            if child_key in value:
                yield from _schema_simplifications(root, child_schema, key, path + (child_key,))
    for proposal in proposals:
        if proposal != value:
            yield ".".join(map(str, full_path)), _set_path(root, full_path, proposal)


def _simplifications(value: Any, path: tuple[Any, ...] = (), root: Any = None) -> Iterator[tuple[str, Any]]:
    if root is None:
        root = value
    proposals: list[Any] = []
    if isinstance(value, bool):
        proposals = [False] if value else []
    elif isinstance(value, int):
        proposals = [0, 1 if value > 0 else -1]
    elif isinstance(value, float):
        proposals = [0.0, 1.0 if value > 0 else -1.0]
    elif isinstance(value, str):
        proposals = ["", value[:len(value) // 2], "x"]
    elif isinstance(value, dict):
        for k, v in list(value.items()):
            for _, candidate in _simplifications(v, path + (k,), root):
                clone = candidate
                yield ".".join(map(str, path + (k,))), clone
        return
    elif isinstance(value, list):
        for i, v in enumerate(value):
            for _, candidate in _simplifications(v, path + (i,), root):
                clone = candidate
                yield ".".join(map(str, path + (i,))), clone
        return
    for proposal in proposals:
        if proposal != value:
            clone = _set_path(root, path, proposal)
            yield ".".join(map(str, path)), clone


def _set_path(root: Any, path: tuple[Any, ...], value: Any) -> Any:
    if not path:
        return value
    clone = dict(root) if isinstance(root, dict) else list(root)
    clone[path[0]] = _set_path(clone[path[0]], path[1:], value)
    return clone


def _load_predicate(expression: str) -> Callable[[Any], bool]:
    """Load simple JSON predicate: dotted path operator JSON-literal."""
    import operator
    import re
    match = re.fullmatch(r"([A-Za-z0-9_.\[\]-]+)\s*(==|!=|>=|<=|>|<|contains)\s*(.+)", expression)
    if not match:
        raise ValueError("predicate syntax: path (==|!=|>=|<=|>|<|contains) JSON_VALUE")
    path, op, literal = match.groups()
    expected = json.loads(literal)
    ops = {"==": operator.eq, "!=": operator.ne, ">=": operator.ge, "<=": operator.le,
           ">": operator.gt, "<": operator.lt, "contains": lambda a, b: b in a}

    def predicate(value: Any) -> bool:
        try:
            for part in re.findall(r"[^.\[\]]+", path):
                value = value[int(part)] if isinstance(value, list) else value[part]
            return bool(ops[op](value, expected))
        except (KeyError, IndexError, TypeError, ValueError):
            return False
    return predicate


def _write_records(records: list[dict[str, Any]], output: str) -> None:
    with (contextlib.nullcontext(sys.stdout) if output == "-" else open(output, "w", encoding="utf-8")) as stream:
        for record in records:
            stream.write(json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    gen = sub.add_parser("generate", help="generate reproducible JSONL cases")
    gen.add_argument("schema", type=Path)
    gen.add_argument("--seed", type=int, default=0)
    gen.add_argument("--output", default="-")
    red = sub.add_parser("reduce", help="reduce a JSON value with a predicate")
    red.add_argument("input", type=Path, help="JSON file containing a body value")
    red.add_argument("--predicate", required=True)
    red.add_argument("--schema", type=Path)
    red.add_argument("--output", default="-")
    args = parser.parse_args(argv)
    try:
        if args.command == "generate":
            schema = json.loads(args.schema.read_text(encoding="utf-8"))
            _write_records(generate(schema, args.seed), args.output)
        else:
            value = json.loads(args.input.read_text(encoding="utf-8"))
            schema = json.loads(args.schema.read_text(encoding="utf-8")) if args.schema else None
            if schema:
                validate_schema(schema)
            result = reduce_case(value, _load_predicate(args.predicate), schema=schema)
            with (contextlib.nullcontext(sys.stdout) if args.output == "-" else open(args.output, "w", encoding="utf-8")) as stream:
                stream.write(json.dumps(result, sort_keys=True, indent=2) + "\n")
    except (OSError, json.JSONDecodeError, SchemaError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
