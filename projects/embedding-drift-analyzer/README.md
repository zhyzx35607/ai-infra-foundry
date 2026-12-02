# Embedding Drift Analyzer

Offline comparison of JSONL embedding populations. A record contains an ID, a finite numeric vector, and optionally a cohort label.

```json
{"id":"doc-001","vector":[0.12,-0.7,0.31],"cohort":"support"}
```

```sh
cargo run --offline --manifest-path projects/embedding-drift-analyzer/Cargo.toml -- \
  --reference reference.jsonl --current current.jsonl --seed 42 --projections 128
```

Input is read incrementally and validates consistent dimensions, unique non-empty IDs, finite values, line size, population size, and total byte size. The CLI collecting mode retains records for comparison and is bounded to 100,000 vectors per population, 4,096 dimensions, 1 MiB per line, and 2 GiB per input. Library consumers can use `for_each_jsonl` to process records with bounded caller-controlled memory.

The JSON report includes thresholds, counts, method, seed, projection count, deterministic classification, and global and cohort summaries. Centroid displacement is exact Euclidean distance, normalized by reference centroid magnitude. Norm shift compares mean L2 norms. Projection distance averages absolute differences between seeded Rademacher projections of population means. These projections estimate centroid displacement and do not capture arbitrary distribution shape or establish ranking impact. Cohort labels absent from either population are omitted from paired cohort comparisons. Cohort summaries with fewer than 30 vectors on either side include a confidence warning.

Classification is `drift_detected` when any normalized centroid, mean norm, or projection estimate exceeds its configured threshold. It is a threshold-based screening result, not a retrieval-quality guarantee.
