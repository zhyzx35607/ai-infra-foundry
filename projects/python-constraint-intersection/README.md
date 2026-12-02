# Python constraint intersection

A standalone Rust analyzer for a bounded subset of Python package version specifiers. It supports `==`, `!=`, `<`, `<=`, `>`, `>=`, `~=`, and `==`/`!=` wildcard prefixes. Version components are numeric, bounded to eight components of at most one billion each, and trailing zero components normalize away.

Input is one JSON object per line with an `environment` object containing the seven Python marker fields and a `requirements` array. Each requirement has a package `name`, optional `specifier` string (comma-separated clauses), and optional `marker`. The marker subset accepts conjunctions of quoted `==` and `!=` comparisons against the supported environment fields. Output is deterministic JSON with per-package feasibility, up to eight concrete candidate versions, diagnostics, and a deletion-minimal conflicting requirement subset.

Run with `cargo run --manifest-path projects/python-constraint-intersection/Cargo.toml`. The fixtures in `fixtures/` demonstrate compatible and conflicting inputs.
