# inference-prefix-trie

A bounded Rust engine for analyzing shared prompt prefixes. Requests are stored in a compressed radix trie with token labels on edges. The planner reports common-prefix lengths, block-aligned reusable lengths, independent and shared prefill token costs, and aggregate savings.

The cost model processes requests in input order. For each request, it finds the longest prefix shared with any earlier request and rounds that length down to a complete `block_size` multiple. Complete leading blocks are assumed reusable; the first request has no reuse. The shared prefill total is the sum of each request's non-reused suffix. This is an estimate of prefill token work, not latency or KV-memory capacity.

Input JSON has the shape `{"requests":[{"id":"a","tokens":[1,2,3]}]}`. IDs must be nonempty and unique. Limits are 100,000 requests, 1,000,000 tokens per request, 10,000,000 total tokens, 10,000,000 trie nodes, and 256 MiB JSON input.

```sh
cargo test --offline --manifest-path projects/inference-prefix-trie/Cargo.toml
cargo fmt --manifest-path projects/inference-prefix-trie/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/inference-prefix-trie/Cargo.toml --all-targets -- -D warnings
cargo run --offline --manifest-path projects/inference-prefix-trie/Cargo.toml -- --workload workload.json --block-size=16
cargo run --offline --manifest-path projects/inference-prefix-trie/Cargo.toml -- --synthetic 42 100 16
```
