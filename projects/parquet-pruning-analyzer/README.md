# Parquet Predicate-Pruning Cost Analyzer

An offline analyzer for compact row-group metadata snapshots. It uses trusted min/max bounds and null counts to prove when a row group cannot match a supported predicate. Missing, incomparable, explicitly unreliable, or contradictory statistics result in an unknown decision and retain the group.

The snapshot JSON has a `row_groups` array. Each group contains `rows`, `total_bytes`, and a `columns` array. A column entry has `column`, optional scalar `min` and `max`, optional `null_count`, and optional `reliable` (default `true`). Scalars are JSON numbers, strings, or booleans. Counts and input size are bounded by the library.

Predicate JSON is tagged by `op`. Comparisons use `compare` with `column`, `cmp` (`eq`, `ne`, `lt`, `le`, `gt`, `ge`), and `value`. Null predicates use `is_null` with `column` and `negated`. Conjunctions use `and` with a `terms` array.

Run with `cargo run -- --metadata fixtures/metadata.json --predicate fixtures/predicate.json`. The deterministic JSON report includes selected group indexes, total estimated avoided bytes, and evidence for each evaluated predicate in each group.
