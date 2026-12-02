# Page-cache and readahead simulator

Deterministic file/page trace simulator with demand reads, adaptive sequential readahead, bounded cache, dirty-page writeback thresholds, per-event metrics, and a JSON policy sweep CLI.

Input is one JSON object: `{"workload":{"accesses":[{"file":"data","page":0,"write":false}]},"config":{"capacity_pages":64,"initial_window":2,"max_window":16,"writeback_threshold":8},"policies":[false,true]}`. Omit config for defaults or policies to compare demand-only and readahead. Traces are limited to one million accesses. Output reports hit rate, prefetched-use ratio, read amplification, and writeback metrics for each policy.

Run offline with `cargo test --manifest-path projects/page-cache-readahead-sim/Cargo.toml --offline` and strict lint with `cargo clippy --manifest-path projects/page-cache-readahead-sim/Cargo.toml --offline -- -D warnings`. Pipe the JSON request to `cargo run --manifest-path projects/page-cache-readahead-sim/Cargo.toml --offline`.
