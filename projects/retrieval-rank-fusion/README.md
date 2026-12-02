# Retrieval Rank Fusion

An offline Rust library and JSONL command-line evaluator for combining ranked candidate lists.

Each input line describes one query. A source contains candidate IDs, positive ranks, and optional finite scores. Duplicate IDs within a source retain every input row in the explanation while contributing one vote: reciprocal-rank fusion uses the candidate's best rank and normalized-score fusion uses its greatest normalized score contribution. The per-source min-max normalization maps observed scores into `[0, 1]`. Equal observed scores map to `1`, and a missing score contributes `0`.

Example:

```json
{"id":"q1","strategy":{"type":"reciprocal_rank","k":60},"sources":[{"name":"lexical","candidates":[{"id":"doc-a","rank":1,"score":12.5}]}],"limit":10,"judgments":[{"candidate":"doc-a","relevance":2}]}
```

For calibrated score fusion, use `{"type":"normalized_score","weights":{"lexical":1.5}}`. Weights are nonnegative and the final contribution is the normalized score multiplied by its source weight. Candidates sort by descending fused score and then ascending candidate ID, independent of input order.

Judgments use nonnegative integer relevance grades. Recall@K counts judged candidates with positive relevance, MRR uses the first positive-relevance result, and NDCG@K uses gain `2^relevance - 1` with logarithmic discount. Metrics are included when judgments are supplied.

Run `cargo run --offline --manifest-path projects/retrieval-rank-fusion/Cargo.toml -- fixtures/hybrid-evaluation.jsonl` from this directory. Use `-` as the input path to read JSONL from stdin.
