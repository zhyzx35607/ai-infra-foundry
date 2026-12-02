# Retrieval Score Calibrator

Offline calibration for heterogeneous retrieval scores. The executable reads JSONL from standard input and writes one deterministic JSON report to standard output.

## Input records

Declare each query and document once, provide one relevance label per query-document pair, and provide one score per source and pair. Scores may be any finite real value.

```jsonl
{"type":"query","query_id":"q1"}
{"type":"document","doc_id":"d1"}
{"type":"label","query_id":"q1","doc_id":"d1","relevant":true}
{"type":"score","query_id":"q1","doc_id":"d1","source":"dense","score":0.82}
```

Each line is limited to 1 MiB and the input is limited to 1 GiB. Identifiers are non-empty and limited to 256 bytes. Duplicate declarations, scores, or labels and dangling references are errors. Every score must have a corresponding label.

## Calibration and threshold planning

`--method quantile` maps observed source scores to their empirical cumulative quantile. `--method piecewise` fits a monotone piecewise-linear empirical relevance mapping with pool-adjacent-violators isotonic regression. Both mappings are non-decreasing and bounded to their observed score domain at the endpoints.

The default operating point maximizes F1. Use `--constraint precision 0.9` to maximize recall subject to minimum precision, `--constraint recall 0.8` to maximize precision subject to minimum recall, or `--constraint cost 3` to minimize total weighted error cost. False-positive and false-negative weights default to 1 and are set with `--fp-cost` and `--fn-cost`. Reports include full threshold sweeps, selected threshold metrics, false-positive cost, total cost, calibration knots, per-query results, and diagnostics for sources with no positive labels, no negative labels, or constant scores.

## Example

```sh
cargo run --offline --manifest-path projects/retrieval-score-calibrator/Cargo.toml -- --method piecewise < labeled.jsonl
```
