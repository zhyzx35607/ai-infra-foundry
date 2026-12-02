# model-config-diff

`model-config-diff` compares top-level JSON model and tokenizer metadata semantically. It supports `config.json`-style model fields (architecture, tensor dimensions, vocabulary, checkpoint tying, position/rope settings, special token IDs, and common generation defaults) and tokenizer fields (vocabulary, special tokens, maximum length, padding and truncation sides). Unknown root fields are preserved in `unknown_changes` for review.

```sh
cargo run --manifest-path Cargo.toml -- fixtures/compatible/before fixtures/compatible/after
```

Each operand may be a JSON file or a directory of top-level `.json` files. Files match by basename. JSON inputs are limited to 1 MiB each. Output is a version 1 JSON report with sorted field paths. Classification is `compatible`, `behavioral`, or `breaking`; exit codes are 0 for compatible/behavioral reports, 2 for breaking changes, and 3 for malformed, oversized, or unreadable input. Breaking fields include architecture, dimensions, vocabulary and special token mappings. Position and generation settings are behavioral. The recognized field subset is intentionally bounded; unknown changes are reported without inferred semantics.

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```
