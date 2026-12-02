# Streaming quantile sketch

A self-contained deterministic KLL-style summary for finite `f64` metrics. Configure the per-level capacity with `Sketch::new(k)`, insert observations, and query any quantile in `[0, 1]`. Retained values carry power-of-two weights. When a level exceeds `k`, sorted values are compacted by deterministic alternating parity and promoted. The exposed configured rank-error estimate is `min(1, 2 / sqrt(k))`. This is an engineering estimate for selecting a configuration, not a formal per-query confidence guarantee.

Compatible sketches have equal `k` and the same format version. `merge` adds represented observation counts and compacts combined levels deterministically. Results are repeatable for the same stream and merge-call order. Because compaction depends on order, different distributed merge trees can produce different valid summaries.

The `QSK2` wire format contains a little-endian payload length and a versioned JSON payload with configuration, levels, weights implicit in level index, compaction counters, and observation count. Deserialization caps payloads at 16 MiB, `k` at 65,536, and levels at 64, and validates finite values and represented counts.

Run the JSONL CLI with either a stream of numeric JSON values, one value per line, or seeded benchmark records. For example:

```sh
printf '1\n2\n3\n' | cargo run --locked --bin workload
printf '%s\n' '{"seed":7,"count":100000,"distribution":"heavy_tail","capacity":256,"shards":4}' | cargo run --locked --bin workload
```

Benchmark records support `uniform`, `skewed`, and `heavy_tail` distributions. They output exact and estimated quantiles, empirical normalized rank error, retained value count, retained bytes, and configured rank-error estimate. Run a reproducible size sweep with:

```sh
for n in 10000 100000 1000000; do
  printf '{"seed":42,"count":%s,"distribution":"uniform","capacity":256,"shards":4}\n' "$n"
done | cargo run --release --locked --bin workload
```
