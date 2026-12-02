# LLM Prefix-Cache Simulator

This standalone Rust crate simulates shared prompt-prefix caching with an uncompressed token trie. Each cached trie edge costs `bytes_per_token` bytes. A request reuses its longest resident prefix, and admission adds the remaining suffix when it meets `min_admit_tokens`. When capacity is needed, the simulator evicts a resident leaf. Evicting a leaf preserves shared ancestors and their capacity accounting.

## Run

```sh
cargo run --manifest-path projects/llm-prefix-cache-simulator/Cargo.toml --offline -- --seed 42 --count 1000 --capacity 1048576 --bytes-per-token 16
```

By default, the CLI prints results for LRU, frequency, and size-aware policies. Select one with `--policy lru`, `--policy frequency`, or `--policy size-aware`. LRU ranks by last access, frequency ranks by access count, and size-aware ranks by estimated bytes per frequency count. Ties use stable trie-node creation order. The latter two policies therefore prefer frequent or high-value reuse while still selecting only leaf entries for eviction.

Use `--trace path.jsonl` to read one request per line. Each line has an `id` string, nonnegative `timestamp`, and array of unsigned integer `tokens`, for example:

```json
{"id":"request-1","timestamp":1700000000,"tokens":[101,102,103,104]}
```

Trace ingestion is bounded to 64 MiB and one million requests by the CLI. The library exposes `parse_jsonl` for custom bounds. Reports include request hit rate, token-weighted reuse, evictions, peak and final bytes, capacity utilization, saved tokens, and estimated prefill-saved fraction. Per-request hit depth, saved tokens, and admitted tokens are available through the library report.

The deterministic synthetic generator accepts a seed, request count, and maximum prompt length. Replaying the same inputs and configuration produces identical reports.

## Verify

```sh
cargo test --manifest-path projects/llm-prefix-cache-simulator/Cargo.toml --offline
cargo clippy --manifest-path projects/llm-prefix-cache-simulator/Cargo.toml --offline -- -D warnings
```
