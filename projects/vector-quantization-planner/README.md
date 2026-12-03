# Vector Quantization Planner

Offline Rust tool for comparing deterministic scalar and product quantization over representative corpus vectors and query probes. Input is bounded JSON with explicit dimension, corpus, queries, `k`, and optional full `corpus_cardinality` for extrapolating index storage.

Run `cargo run --manifest-path projects/vector-quantization-planner/Cargo.toml --offline -- demo` for the bundled sweep, or pass a dataset JSON path. The `sweep <dataset.json> <constraints.json>` form accepts `max_index_bytes` and `min_recall` constraints. Output includes each candidate's bytes per vector, estimated index bytes, reconstruction MSE, recall@k, and mean rank displacement, with feasible candidates listed separately. Ties are resolved by storage, error, then quantizer description.

Vectors are finite f32 arrays, dimension must match, and input limits cap the corpus at one million vectors and query probes at one hundred thousand. Scalar bins are fitted per vector; product quantization partitions dimensions into equal contiguous subspaces and fits bins per subspace. This deliberately estimates code payload and excludes shared codebooks, headers, and storage-engine overhead.
