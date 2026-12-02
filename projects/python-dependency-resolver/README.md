# Python dependency resolution core

Offline deterministic resolver for versioned JSON snapshots. The engine accepts schema version 1, selects the highest compatible numeric dotted release, backtracks when transitive requirements conflict, and returns a name-sorted lock plan. It supports `==`, `!=`, `<`, `<=`, `>`, `>=`, comma conjunctions, and `~=`. Names are normalized case-insensitively with underscore/dot equivalence. Marker support is a bounded conjunction of `==`/`!=` string clauses, including `extra`; environment values come from the snapshot. Resolution never accesses a network.

Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo run -- fixtures/satisfiable.json`.

Input shape: `{ "schema_version": 1, "environment": {"python_version":"3.11"}, "roots": [{"name":"demo","specifier":">=1"}], "packages": [{"name":"demo","releases":[{"version":"1.2"}]}] }`.
