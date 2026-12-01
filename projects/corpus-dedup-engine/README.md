# corpus-dedup-engine

A deterministic JSONL corpus deduplicator with exact SHA-256 fingerprints, seeded MinHash signatures, configurable LSH bands, and shingle Jaccard verification. Each line must be a JSON object whose configured field (default `text`) is a string. Canonicalization collapses Unicode whitespace runs. Empty canonical records are handled as valid records.

Run with `cargo run --release -- input.jsonl --threshold 0.8 --hashes 64 --bands 16 --seed 42`. Choose `--shingle tokens` or `--shingle characters`, `--shingle-size`, `--max-record-bytes`, `--memory-limit-bytes`, and `--temp-dir` to control operation. The CLI prints counts and stable clusters with similarity evidence. Record content and signature bytes are written to temporary files.

The configured index memory limit is enforced during ingestion. If exact/bucket/signature state exceeds it, processing returns an explicit error rather than allowing index growth beyond the configured bound. Candidate evidence is deduplicated and clusters use the lowest input record ID as representative.

Run `cargo test` and `cargo clippy --all-targets -- -D warnings` from this directory.
