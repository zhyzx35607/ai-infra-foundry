# Streaming JSONPath Index

`jsonpath-index` reads JSONL one bounded record at a time and stores scalar postings with source line and byte-offset provenance. Its JSONPath subset supports `$`, dotted properties, quoted bracket properties, array indexes, and `.*` / `[*]` wildcards. Each selected path can expand into multiple scalar postings per source record.

The index format is versioned and checksummed. Records are encoded in deterministic sorted order, and writes replace the destination atomically.

```sh
cargo run --manifest-path Cargo.toml -- index input.jsonl index.bin --path '$.user.id' --path '$.events[*].type'
cargo run --manifest-path Cargo.toml -- query index.bin --path '$.user.id' --equals '42'
cargo run --manifest-path Cargo.toml -- query index.bin --path '$.user.id' --exists
```

Ingestion limits are configurable with `--max-line-bytes`, `--max-token-bytes`, `--max-depth`, `--max-paths`, and `--max-postings`. Token limits apply to path expressions and decoded JSON strings, keys, and numbers. Equality values use JSON scalar syntax, preserving distinctions between strings, booleans, null, and numeric values. Query results are JSONL postings containing the selected path, typed value, one-based source line, and zero-based source byte offset.
