# Vector Search Recall Evaluator

Offline evaluator for approximate nearest-neighbor query results. Input is one bounded JSON document containing a vector corpus, query vectors, and one or more parameter sweeps. Each sweep supplies one approximate ID list per query, optional per-query error strings, latency samples in microseconds, and index size in bytes.

Run `cargo run --manifest-path projects/vector-search-recall-evaluator/Cargo.toml -- INPUT.json OUTPUT_PREFIX`. Use `-` as the input path to read standard input. The command writes `OUTPUT_PREFIX.json` with aggregate and per-query metrics, plus `OUTPUT_PREFIX.csv` with sweep aggregates.

Supported metrics are `squared_euclidean`, `euclidean`, and `cosine`. Exact neighbors order by ascending distance and then ascending identifier. Cosine distance is zero for two zero vectors and one when exactly one vector is zero. IDs are unique within the corpus and query sets. `k` is between 1 and 1000, and each approximate list may contain at most `k` known, unique corpus IDs.

Inputs are limited to 64 MiB, 100,000 corpus vectors, 10,000 queries, 4,096 dimensions, and 1,000 results per query. Coordinates and latency samples must be finite. The fixture `fixtures/seeded.json` has exact neighbors `[a, b]`; its approximate `[a, c]` list yields recall-at-2 of `0.5`.

Run tests and strict lint with `cargo test --manifest-path projects/vector-search-recall-evaluator/Cargo.toml` and `cargo clippy --manifest-path projects/vector-search-recall-evaluator/Cargo.toml -- -D warnings`.
