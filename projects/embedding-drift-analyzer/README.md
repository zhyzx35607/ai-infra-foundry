# Embedding Drift Analyzer

A deterministic offline analyzer for two JSONL populations of embedding vectors. Each line contains an ID shared across populations and a numeric vector.

```json
{"id":"doc-001","vector":[0.12,-0.7,0.31]}
```

Run the analyzer with:

```sh
cargo run --offline --manifest-path projects/embedding-drift-analyzer/Cargo.toml -- \
  --reference reference.jsonl --current current.jsonl
```

Thresholds can be set with `--mean-threshold`, `--variance-threshold`, `--norm-threshold`, and `--neighborhood-threshold`. Output is one stable JSON object containing per-dimension population moments, norm means and one-dimensional Wasserstein distance, deterministic cosine-neighbor overlap for up to 128 shared IDs, and findings ranked by threshold multiple.

The reader bounds each line to 1 MiB, total input to 512 MiB, each population to 10,000 vectors, dimensions to 4,096, and absolute coordinate values to 1e100. Neighborhood comparisons require at least three IDs shared by both populations. Files in `fixtures/` cover identical, shifted, dimension-mismatched, malformed, and oversized input.
