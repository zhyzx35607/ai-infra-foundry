# Incremental Token Stream

This std-only Rust crate tokenizes arbitrary byte chunks with half-open absolute byte offsets. `Tokenizer` documents the feed/finalize contract. `BpeStream` retains the suffix that can still participate in a ranked merge and emits only stable tokens. For a vocabulary whose longest token spans `M` bytes, retained state after a successful feed is at most `2 * (M - 1)` bytes without UTF-8 validation. Validation can retain up to three more bytes for an incomplete UTF-8 sequence. During a feed, that suffix coexists with the supplied chunk.

Byte-level tokenization accepts every byte sequence. Optional `with_utf8_validation`, enabled before feeding any bytes, accepts incomplete code points across `feed` calls, rejects malformed bytes with `InvalidUtf8` at the first offending sequence's byte offset, and reports a trailing incomplete sequence from `finalize` as `IncompleteUtf8`. A failed feed accepts none of that feed's bytes. An incomplete `finalize` leaves the stream open so the missing bytes can be supplied before retrying.

`ByteBpe::try_new` accepts `(left_id, right_id, rank, result_id)` entries and validates that result IDs are unique and above 255, pairs are unique, and each merge references bytes or results from earlier ranks. Initial symbols have IDs 0–255. At each iteration the lowest-ranked available adjacent pair is merged, with ties resolved at the leftmost byte offset. Unmerged bytes use their byte value as token ID; merged IDs are supplied by the caller. A merge file for the CLI contains those four decimal integers per line; blank lines and `#` comments are ignored. Without `--merges`, the CLI uses byte tokens only.

```sh
cargo test --manifest-path projects/incremental-token-stream/Cargo.toml --offline
cargo clippy --manifest-path projects/incremental-token-stream/Cargo.toml --offline --all-targets -- -D warnings
cargo run --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin incremental-token-stream -- --chunk-size 7 --max-input 100000 input.bin
cat input.bin | cargo run --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin incremental-token-stream -- --chunk-size 1 -
cargo run --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin incremental-token-stream -- --validate-utf8 input.txt
cargo run --release --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin token-stream-bench -- --smoke
cargo run --release --offline --manifest-path projects/incremental-token-stream/Cargo.toml --bin token-stream-bench -- 1000000
```

Token records are JSONL on stdout with `id`, `start`, and `end` fields. A final JSON summary containing token count, input byte count, and peak retained bytes is written to stderr. `--max-input` sets the total accepted input limit in bytes. The deterministic benchmark compares whole-buffer and streaming throughput at chunk sizes 1, 7, and 4096, verifies token digests, and checks peak buffering against its chunk-aware bound.
