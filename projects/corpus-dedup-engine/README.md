# corpus-dedup-engine

A deterministic JSONL corpus deduplicator with exact SHA-256 fingerprints, seeded MinHash signatures, configurable LSH bands, and shingle Jaccard verification. Each line must be a JSON object whose configured field (default `text`) is a string. Canonicalization collapses Unicode whitespace runs. Empty canonical records are handled as valid records, and a line larger than `--max-record-bytes` is rejected before JSON parsing.

Run with `cargo run --release -- input.jsonl --threshold 0.8 --hashes 64 --bands 16 --seed 42`. Choose `--shingle tokens` or `--shingle characters`, `--shingle-size`, `--max-record-bytes`, `--memory-limit-bytes`, and `--temp-dir` to control operation. The CLI prints counts and stable clusters with similarity evidence. Record content and signature bytes are written to temporary files.

Text, record metadata, and candidate edges are spooled to temporary files. The `--memory-limit-bytes` setting caps the in-memory ingestion index; a workload whose active exact/LSH index and per-record working buffers exceed that limit fails with an explicit error. Temporary files are removed on success and ordinary errors. Candidate pairs are verified with shingle Jaccard similarity. Clusters use the lowest input record ID as representative and are ordered deterministically.

The library's `ResultSet` materializes final clusters and their evidence, so callers with very large duplicate output should account for that output separately. The JSONL reader, disk-backed record data, and ingestion candidate generation do not retain the full corpus text in memory.

Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `sh benches/synthetic.sh` from this directory.
