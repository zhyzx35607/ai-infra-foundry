# Schema Compatibility Engine

This package compares two bounded JSON Schema documents. It models backward compatibility as acceptance of new-writer data by old readers, and forward compatibility as acceptance of old-writer data by new readers. Each diagnostic names the affected JSON Pointer, severity, rule, and direction.

Supported constraints include primitive and union `type`, `properties`, `required`, `enum`, `additionalProperties`, `items`, and structural `oneOf`, `anyOf`, and `allOf`. The union-combinator keywords are parsed and validated for bounded documents. Compatibility analysis currently evaluates their top-level type only. `$ref`, pattern constraints, numeric/string bounds, tuple validation, and boolean schemas are rejected as unsupported so results remain explicit.

Run from this directory with `python -m schema_compat_engine old.json new.json`. Output is deterministic JSON. `--fail-on breaking` returns status 1 if both directional guarantees do not hold, while `--fail-on backward`, `forward`, and `any` select another CI policy. Invalid input returns status 2.

Run tests with `python -m pytest tests`.
