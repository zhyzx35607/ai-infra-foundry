# Streaming embedding drift monitor

Offline Rust monitor for JSONL embedding batches. It retains Welford moments, fixed per-coordinate histograms, and optional seeded Rademacher projection moments. No raw rows are retained. Histograms have fixed `dimension × bins` memory; dimensions, bins, projections, line size, and sample counts are bounded by configuration and hard limits.

Rows are bare arrays or `{"embedding": [...]}` objects. Fit a reference, summarize an incoming batch, and compare:

```sh
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- fit 3 reference.jsonl reference.json 64 100000 16
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- update reference.json incoming.jsonl current.json 100000
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- compare reference.json current.json 30
# Or compare a reference directly with JSONL:
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- compare reference.json incoming.jsonl 30
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- benchmark 100000
```

`fit` accepts dimension, input, output, optional histogram bins (default 64), maximum rows (default 1,000,000), and projection count (default 16). The hard limits are 2,000,000 histogram cells and 1,024 projections. Comparison reports standardized mean shift against reference standard deviation, symmetric variance ratio, per-dimension empirical CDF distance, projection mean shift, and sorted affected dimension indices. Status is `insufficient_evidence`, `stable`, or `drift_detected`; schema and projection configuration must match. Alerts use fixed thresholds from the library `Policy`. Summary statistics are descriptive screening signals, not inferential confidence intervals.
