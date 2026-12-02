# Incremental Token Stream

This std-only Rust crate tokenizes arbitrary byte chunks with half-open absolute byte offsets. `Tokenizer` documents the feed/finalize contract; `BpeStream` preserves the suffix that can still participate in a ranked merge. Buffering is bounded by the largest merge result plus the most recently supplied input chunk. The byte-level tokenizer accepts any bytes. Optional `with_utf8_validation` rejects malformed sequences with `InvalidUtf8` and rejects a trailing incomplete sequence at `finalize` with `IncompleteUtf8`; validation retains an incomplete suffix between calls.

`ByteBpe::new` accepts `(left_id, right_id, rank, result_id)` entries. Initial symbols have IDs 0–255. At each iteration the lowest-ranked available adjacent pair is merged. A merge file for the CLI contains those four decimal integers per line; blank lines and `#` comments are ignored. Without `--merges`, the CLI uses byte tokens only.

```sh
cargo test --manifest-path projects/incremental-token-stream/Cargo.toml --offline
cargo run --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin incremental-token-stream -- --chunk-size 7 --max-input 100000 input.bin
cat input.bin | cargo run --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin incremental-token-stream -- --chunk-size 1 -
cargo run --release --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin token-stream-bench -- 1000000
```

Token records are JSONL on stdout. A final JSON summary containing input byte count and peak retained bytes is written to stderr. The benchmark reports whole-buffer and streaming throughput and measured peak stream buffering at chunk sizes 1, 7, and 4096.
