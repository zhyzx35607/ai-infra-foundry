# Hybrid Rank Fusion

A backend-independent Rust engine for deterministic fusion of ranked lexical and vector result lists. Each JSONL scenario supplies an `id`, a strategy, `lists` of `{ "source", "results": [{ "document_id", "rank", "score?" }] }`, and an optional output `limit`.

`reciprocal_rank` uses `1 / (k + rank)` per occurrence and sums evidence across sources. `weighted_rank` requires one nonnegative weight per source and adds `weight * (max_rank - rank + 1) / max_rank`, normalizing each nonempty source against its worst observed rank. Repeated identities are deduplicated in output while all per-occurrence source, rank, score, and contribution evidence is retained. Ties sort by document identity; evidence sorts by source, rank, and score, so source-list ordering does not affect output.

Run `cargo run --manifest-path projects/hybrid-rank-fusion/Cargo.toml -- scenarios.jsonl`; pass `-` to read standard input. Each input line emits one explainable JSON result. Input lines, scenario count, source count, result count, labels, identities, weights, and rank parameters are bounded, and unknown fields or invalid parameters are rejected.
