# Context Budget Planner

An offline deterministic Rust planner for selecting context items under a token budget. Items support priority, source, mandatory status, and dependency constraints. Selection maximizes additive utility (priority by default), reports excluded and dependency-blocked items, and marks mandatory dependency-closure infeasibility explicitly. Equal-utility plans prefer lower token use and then lexicographic item IDs.

Input is JSONL, one item per line. Run `cargo run --manifest-path Cargo.toml -- fixture.jsonl 18` for one plan, or `cargo run --manifest-path Cargo.toml -- fixture.jsonl sweep:8:32:4` for a utility/token curve. Use `-` in place of the input path to read stdin. Optional utility syntax is `priority` or `power:EXPONENT`.

Run `cargo test --manifest-path Cargo.toml` and `cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings` for verification.
