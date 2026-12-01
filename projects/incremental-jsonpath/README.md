# Incremental JSONPath

A bounded JSONPath subset with root `$`, dot and quoted children, indices, wildcards, recursive descent (`..name`, `..*`), and single-property scalar filters (`[?(@.x >= 3)]`). Expressions outside this grammar return stable diagnostic codes and offsets.

The API accepts a `Read` stream and reports matched values. Limits bound input bytes, document nesting, and matches. The CLI supports `query EXPR FILE` (`-` reads stdin) and `benchmark [count]`, which emits one JSON summary comparing streaming token deserialization and a materializing reference. Run `cargo test --manifest-path projects/incremental-jsonpath/Cargo.toml` and `cargo clippy --manifest-path projects/incremental-jsonpath/Cargo.toml --all-targets -- -D warnings`.
