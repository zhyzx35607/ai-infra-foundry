# Python Typing API Diff

`typing-api-diff BEFORE AFTER` extracts public declarations from two Python package trees and reports source-level typing compatibility findings. It parses source without importing either package. Modules export public declarations by default, honor module `__all__`, and can use an explicit JSON map such as `{"exports": {"demo": ["Widget", "parse"]}}` with `--exports`.

The extractor follows imports and re-exports across modules, records source file and line, captures overload declarations, aliases, parameter kinds and defaults, and normalizes annotation expressions including unions, generics, literals, callables and string forward references.

Run `python -m typing_api_diff BEFORE AFTER --format json` from this directory, `pytest`, and `ruff check typing_api_diff tests`.
