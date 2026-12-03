# corpus-dedup-engine

A deterministic JSONL corpus deduplicator with exact SHA-256 fingerprints, seeded MinHash signatures, configurable LSH bands, and shingle Jaccard verification. Each line must be a JSON object whose configured field (default `text`) is a string; dotted field paths are supported. Canonicalization collapses Unicode whitespace runs. Empty canonical records are valid, and a line larger than `--max-record-bytes` is rejected before JSON parsing.

Run with `cargo run --release -- input.jsonl --threshold 0.8 --hashes 64 --bands 16 --seed 42`. Choose `--shingle tokens` or `--shingle characters`, `--shingle-size`, `--max-record-bytes`, `--memory-limit-bytes`, and `--temp-dir` to control operation. The CLI reports input count, exact-canonical unique count, exact duplicate count, candidate-pair count, and peak buffered-byte estimate, then prints stable clusters with evidence. `duplicate_records` counts exact canonical-text duplicates; near matches appear in clusters without changing that exact count. Representatives are the lowest input IDs in each cluster.

Text, record metadata, and candidate edges are spooled to temporary files. The `--memory-limit-bytes` setting bounds the in-memory exact/LSH index, candidate sorting and verification, clustering structures, and materialized result; a workload that cannot fit fails with an explicit error. Temporary files are removed on success and ordinary errors. Candidate pairs are verified with shingle Jaccard similarity. Output ordering, seeded hashing, and cluster membership are deterministic for the same input and options.

The library's `ResultSet` materializes final clusters and their evidence within the configured memory budget. The bounded JSONL reader and disk-backed record data avoid retaining the full corpus text in memory.

Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `sh benches/synthetic.sh` from this directory. The seeded synthetic benchmark checks byte-for-byte repeatability, exact duplicate counts, near-match cluster evidence, and rejection when the configured memory budget is too small for the workload.
