# Python Wheel Resolver

Static resolver for local distribution metadata. It parses wheel filename tags and a bounded numeric version syntax without importing or executing package code.

Version constraints support comma-separated `==`, `===`, `!=`, `<`, `<=`, `>`, `>=`, `~=`, and wildcard `==`/`!=` (`1.2.*`). Versions are numeric dot-separated releases with an optional `.postN`; prereleases, epochs, local versions, and arbitrary PEP 440 clauses are rejected explicitly.

Metadata JSON has `environment` (`python`, `platform`, and optional `implementation`, `abi`, or ordered `supported_tags`), `requirements` as a package-to-specifier object, and `packages` entries with `name` and `versions`. Each version has `version`, `wheels` filenames, and optional `dependencies` mapping names to specifiers. The default target ranks exact implementation/ABI/platform wheels before compatible Python/platform and universal tags; provide `supported_tags` to define a complete ordered target tag set.

Run `python -m python_wheel_resolver.cli fixture.json` from this directory. Output is deterministic JSON with selected wheels and rejected candidate reasons. A resolution failure reports the dependency path. The resolver intentionally does not inspect metadata embedded in archives or execute distribution code.
