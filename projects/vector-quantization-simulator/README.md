# Vector Quantization Error and Recall Simulator

Offline Rust simulator for scalar quantization and product quantization (PQ). It trains deterministic per-dimension scalar ranges or deterministic k-means codebooks, reconstructs stored vectors, then compares query nearest neighbors against exact float32 search. Reports recall@k, mean squared reconstruction error, and estimated storage bytes (packed vector codes plus PQ codebooks).

Dataset JSON contains `vectors` and `queries`, each a nonempty array of equal-length finite numeric arrays. Limits are 100,000 vectors, 10,000 queries, 4,096 dimensions, and 100 million vector cells. Evaluation config is either `{"kind":"scalar","bits":8}` or `{"kind":"product","bits":4,"subvectors":8,"iterations":8}`. PQ requires dimensions evenly divisible by subvectors and codebook bits in 1..=8. Scalar bits are 1..=16.

Run `cargo run --offline --manifest-path projects/vector-quantization-simulator/Cargo.toml -- eval DATASET.json CONFIG.json` or `... -- sweep DATASET.json SWEEP.json`. Pass `-` for either JSON input to read standard input. A sweep JSON provides a byte memory budget, `k`, candidate scalar and product bit widths, candidate subvector counts, and optional k-means iterations. Results meeting the budget are ranked by recall, then reconstruction error, storage, and stable config serialization. The seeded example is in `fixtures/`.
