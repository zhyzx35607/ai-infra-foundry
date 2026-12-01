# Mergeable Quantile Sketch

`mergeable-quantile-sketch` provides a streaming, bounded-memory quantile
summary for telemetry values. It maps finite IEEE-754 `f64` values into an
ordered fixed-width grid and stores only nonempty bin counts, the count, and
exact extrema. Duplicate values are counted exactly; minimum and maximum
queries return exact observed values, including extreme finite values.

The width is configurable from 1 to 16, limiting storage to at most `2^width`
bins. Merging adds counts for identical bins and combines extrema. This
representation is canonical, so merge order does not affect the serialized
result. The reported rank-error bound is the largest retained bin's weight
divided by the observation count. This is an observed bound for the current
summary, not a distribution-independent guarantee for all possible inputs.
It estimates rank rather than value distance; distributions with many distinct
values represented by one bin can have a less useful value estimate.

Summaries serialize as version 1 JSON. Deserialization checks version, width,
bin range, total counts, extrema, and unknown fields. All inputs must be finite.

```sh
cargo run --manifest-path projects/mergeable-quantile-sketch/Cargo.toml -- ingest --width 12 --quantiles 0.5,0.9,0.99 input.jsonl
cargo run --manifest-path projects/mergeable-quantile-sketch/Cargo.toml -- synthetic --count 10000 --seed 42 --distribution heavy | cargo run --manifest-path projects/mergeable-quantile-sketch/Cargo.toml -- ingest -
cargo run --manifest-path projects/mergeable-quantile-sketch/Cargo.toml -- bench --count 100000 --seed 42 --width 12
cargo test --manifest-path projects/mergeable-quantile-sketch/Cargo.toml --offline
cargo clippy --manifest-path projects/mergeable-quantile-sketch/Cargo.toml --offline -- -D warnings
```

JSONL ingestion accepts a JSON number or an object with numeric `value` per
line. Output includes quantile estimates, bin count, serialized summary, and
the rank-error estimate. The benchmark uses seeded uniform, cubic-skewed, and
signed Pareto-like heavy-tailed samples and compares summary bytes and measured
rank error against exact sorted values. At 100,000 items, seed 42 and width 12,
the observed maximum rank errors were 0.00027 (uniform), 0.00027 (skewed), and
0.00007 (heavy), below the reported 0.00033 largest-bin bound in each case.
