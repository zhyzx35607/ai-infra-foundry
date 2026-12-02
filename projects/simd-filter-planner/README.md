# SIMD filter planner

A deterministic analytical workload model for columnar predicate scans. The planner compares scalar predicate evaluation, SIMD batches, and bitmap materialization using estimated cycles and attributed memory traffic. A JSON CLI accepts one scenario or sweeps selectivity and batch width.

```sh
printf '%s\n' '{"mode":"plan","scenario":{"rows":1000000,"value_width_bytes":8,"selectivities":[0.01,0.5],"batch_width":8}}' | cargo run --offline --manifest-path projects/simd-filter-planner/Cargo.toml
```

Sweep both selectivity and batch width with:

```sh
printf '%s\n' '{"mode":"sweep","scenario":{"rows":1000000,"value_width_bytes":8,"selectivities":[0.1],"batch_width":8},"selectivities":[0.001,0.1,0.8],"batch_widths":[4,8,16,32]}' | cargo run --offline --manifest-path projects/simd-filter-planner/Cargo.toml
```

Each scenario requires positive `rows`, `value_width_bytes`, and `batch_width`, plus a nonempty list of selectivities in `[0,1]`. Optional fields configure cache-line size, cache residency, and per-row/batch cycle costs. Defaults are 64-byte cache lines, 25% residency, 3 scalar predicate cycles per row, 0.45 SIMD cycles per lane, 8 cycles per batch, and 0.65 bitmap predicate cycles per row. All numeric parameters are validated.

Output contains the cost ranking, intermediate cardinality for a conjunction of independent predicates (provided in `predicate_selectivities`), and per-strategy attribution for predicate, memory, materialization, and output costs. Bitmap storage uses one bit per input row and therefore remains fixed as selectivity changes. Costs are comparative estimates, not CPU benchmarks: the assumptions disclose the omitted hardware, branch, decompression, alignment, and scheduling effects.
