# Python marker resolver

Deterministic JSONL evaluator for a bounded PEP 508 marker subset. Each input line is an object with `environment` and `requirements`. Requirement records have `name`, optional `extras`, optional `marker`, and nested `dependencies`.

The accepted grammar is comparisons joined by `and` and `or`, with parentheses; `and` has higher precedence. Comparison operators are `==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, and `not in`. Values may be single- or double-quoted strings. Version ordering for `python_version` and `python_full_version` compares numeric dot-separated components. Other values compare lexically. `extra` is checked for each requested extra. Supported variables: `python_version`, `python_full_version`, `implementation_name`, `sys_platform`, `platform_system`, `platform_machine`, `os_name`, and `extra`.

Run with `cargo run --manifest-path projects/python-marker-resolver/Cargo.toml`; output is one stable JSON object per input line. Unsupported variables, malformed expressions, and cycles appear in `diagnostics`.
