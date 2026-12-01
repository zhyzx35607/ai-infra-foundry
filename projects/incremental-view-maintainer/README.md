# Incremental View Maintainer

A standalone Rust engine for maintaining grouped `count`, `sum`, `min`, and `max` aggregates and equijoins over inserted and deleted rows. Relation rows are counted multisets; an optional schema key defines row identity, while schemas without a key use the complete row. A delta event is validated and applied to a staged state, so any invalid row or underflow rejects the complete batch.

## JSONL protocol

Each input line is one event. Lines are limited to 16 MiB by default (`--max-line-bytes`, maximum 64 MiB). Define relations before use, then register views and send delta batches. Every accepted event emits a deterministic snapshot. Aggregate columns are named `count_N`, `sum_N`, `min_N`, or `max_N` in measure order. A joined row prefixes fields with `left.` and `right.`; its multiplicity is the product of matching input multiplicities.

```json
{"type":"define","schema":{"name":"sales","fields":[{"name":"id","type":"integer"},{"name":"team","type":"string"},{"name":"amount","type":"integer"}],"key":["id"]}}
{"type":"aggregate","name":"totals","relation":"sales","group_by":["team"],"measures":[{"op":"count"},{"op":"sum","field":"amount"},{"op":"min","field":"amount"}]}
{"type":"delta","relation":"sales","changes":[{"row":{"id":1,"team":"ops","amount":8},"weight":2}]}
```

Snapshots contain the accepted batch sequence, the number of row changes in the triggering batch, and all registered views. Invalid input exits nonzero with a line-numbered diagnostic; it does not emit a snapshot for the rejected event.

## Verification

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
