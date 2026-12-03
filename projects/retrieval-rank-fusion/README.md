# Retrieval Rank Fusion

An offline Rust library and JSONL command-line evaluator for combining ranked candidate lists.

Each input line describes one query. A source contains candidate IDs, positive ranks, and optional finite scores. A candidate receives at most one contribution from each source. Duplicate IDs within a source retain all ranks and scores in that source's explanation while contributing one vote: reciprocal-rank fusion uses the best (lowest) rank, and normalized-score fusion uses the greatest normalized value. Per-source min-max normalization maps observed scores into `[0, 1]`; equal observed scores map to `1`, and a missing score contributes `0`.

Example:

```json
{"id":"q1","strategy":{"type":"reciprocal_rank","k":60},"sources":[{"name":"lexical","candidates":[{"id":"doc-a","rank":1,"score":12.5}]}],"limit":10,"judgments":[{"candidate":"doc-a","relevance":2}]}
```

For calibrated score fusion, use `{"type":"normalized_score","weights":{"lexical":1.5}}`. Weights are nonnegative and each source's contribution is its best normalized value multiplied by its weight. The result lists one explanation per candidate/source pair, including every original rank and score, the normalized value, weight, and contribution. Candidates sort by descending fused score and then ascending candidate ID, independent of input order.

Judgments use nonnegative integer relevance grades. `limit` controls both the number of returned candidates and the K used for Recall@K and NDCG@K. Recall counts judged candidates with positive relevance, MRR uses the first positive-relevance result, and NDCG uses gain `2^relevance - 1` with logarithmic discount. Gain scaling keeps NDCG finite even for very large `u32` grades. Metrics are included when judgments are supplied.

Run `cargo run --offline --manifest-path projects/retrieval-rank-fusion/Cargo.toml -- fixtures/hybrid-evaluation.jsonl` from this directory. Use `-` as the input path to read JSONL from stdin. The fixture includes a duplicate `alpha` rank, an `alpha`/`delta` RRF tie, reversed source order, and a weighted normalized-score query with a duplicate `beta` score. The two RRF records both order candidates as `beta`, `alpha`, `delta`; with `limit=3`, Recall@3 and MRR are `0.5`. NDCG@3 is `(3 / log2(3)) / (3 + 1 / log2(3))`, approximately `0.521296`; `gamma` is relevant but falls at rank 4.
