# Checkpoint Delta Transfer

A standalone Rust tool that creates versioned checkpoint manifests with streaming SHA-256 and buzhash content-defined chunking, matches source chunks against a destination manifest, and verifies each chunk plus the whole-file digest during streaming reads.

## Build and test

```sh
cargo test --manifest-path projects/checkpoint-delta-transfer/Cargo.toml
cargo clippy --manifest-path projects/checkpoint-delta-transfer/Cargo.toml --all-targets -- -D warnings
```

## CLI

```sh
cargo run --manifest-path projects/checkpoint-delta-transfer/Cargo.toml -- manifest checkpoint.bin checkpoint.json
cargo run --manifest-path projects/checkpoint-delta-transfer/Cargo.toml -- plan new-checkpoint.json old-checkpoint.json
cargo run --manifest-path projects/checkpoint-delta-transfer/Cargo.toml -- verify checkpoint.bin checkpoint.json
```

`manifest` accepts `--min`, `--average`, and `--max` byte counts. The average must be a power of two for the rolling-hash boundary mask. Manifests declare their version and algorithm, source name, size, modification timestamp when available, whole-file SHA-256, and ordered chunk digests and lengths. The planner emits an ordered recipe with reusable destination chunk indexes and chunks requiring transfer. Its transfer bytes are the bounded payload requirement for rebuilding the source from whole reusable chunks.

Input defaults are capped at 1 TiB and manifests at four million chunks. `verify` reads a chunk at a time, checks its SHA-256 digest, then validates source length and whole-file digest, rejecting truncation and trailing bytes.
