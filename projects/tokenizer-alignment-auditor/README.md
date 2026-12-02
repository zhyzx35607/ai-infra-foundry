# Tokenizer Alignment Auditor

Offline validation and deterministic comparison of tokenized batch snapshots. The tool checks each sample for invalid UTF-8 byte offsets, backwards or overlapping token ranges, uncovered text, truncation loss, invalid source spans, misuse of padding IDs, inconsistent batch widths, and token-budget overruns.

## Snapshot schema v1

See `schema-v1.json`. Offsets and source spans are half-open UTF-8 byte offsets into `text`. Every sample has a stable `id`, original `text`, and ordered token objects. Tokens identify `id`, `offset`, and optional `special` and `padding` flags. The batch's `padding_id` defines the only valid ID for padding tokens. `source_spans` can preserve upstream source segments for auditing. For truncated text, set `truncated: true` and provide `original_text_len` in UTF-8 bytes to identify the lost suffix. `token_budget` is checked against non-padding tokens.

## CLI

```sh
cargo run --manifest-path Cargo.toml -- validate tests/fixtures/valid.json
cargo run --manifest-path Cargo.toml -- diff tests/fixtures/valid.json tests/fixtures/corrupt.json
```

`validate` prints a sorted JSON array of findings. `diff` emits sorted JSONL findings tagged with `before` or `after`, making unchanged inputs deterministic and changes attributable to a sample and span. Errors reading malformed JSON or unsupported versions exit nonzero.

## Verification

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```
