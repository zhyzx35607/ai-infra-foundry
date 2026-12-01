# SQL Plan Regression

A database-agnostic plan normalizer, structural fingerprinter, and pairwise regression analyzer.

## JSON input subset

Each plan is a JSON object with an `operator` string and optional `relation` string, `cost` number, `children` array, and arbitrary scalar or nested JSON attributes. For PostgreSQL `EXPLAIN (FORMAT JSON)` compatibility, the parser also accepts a top-level `Plan` object and the keys `Node Type`, `Relation Name`, `Total Cost`, and `Plans`. A node must provide an operator. Child arrays contain nodes in execution-plan order. Unknown fields are preserved as attributes and included in the fingerprint unless named as volatile.

The parser rejects trees deeper than 128 levels or larger than 100,000 nodes by default. Consumers using the library can set both limits in `Options`. The default volatile set removes runtime observations and IDs (`actual_time`, `actual_rows`, `actual_loops`, `plan_id`, `query_id`) from attributes. Operator, relation, and child ordering always remain structural. Cost is omitted from fingerprints and compared separately.

Fingerprints use FNV-1a 64-bit over canonical JSON. They are deterministic regression identifiers, not cryptographic hashes. Diagnostics include operator/relation changes, child ordering changes, and estimated cost deltas. When child identities are the same set in a different order, child comparisons match on operator and relation so local cost changes remain attributed to the same scan.

## CLI

```text
cargo run -- --before before.json --after after.json [--cost-threshold 10] [--volatile actual_time,query_id]
```

The CLI emits deterministic JSON with before and after fingerprints, equivalence, and sorted diagnostics. Cost threshold filters absolute estimated-cost deltas at or below the configured value.
