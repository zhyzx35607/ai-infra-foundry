# LLM Prefix Memory Estimator

Builds a deterministic token-prefix trie over a JSONL workload and estimates the storage saved by storing each distinct prefix token once.

Each JSONL record has `tokens` (an array of unsigned token IDs), optional positive `weight` (default `1`), and optional `segment` (default empty string). The parser bounds each line, request count, and tokens per request. Empty lines are ignored.

Run `cargo run --manifest-path projects/llm-prefix-memory-estimator/Cargo.toml -- workload.jsonl 2 32 0.1` to set bytes per token, layer count, and maximum low-reuse fraction. The default cost is one byte per token per layer. Prefix entries with weighted use above one contribute to sharing statistics. Trie node counts include all distinct non-empty prefixes.
