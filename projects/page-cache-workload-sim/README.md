# Linux page-cache workload simulator

A deterministic, unprivileged simulator for logical page-cache traces. It models demand page reads, configurable sequential readahead, and bounded LRU or clock-style replacement. Metrics include hit ratio, fetched and demand bytes, readahead usefulness, eviction rate, working-set size, and cache pressure.

Input is one JSON request, supplied as a file path or `-` for stdin. Page IDs and synthetic working sets are bounded; traces are limited to one million requests.

```json
{
  "trace": {"type":"synthetic", "kind":"mixed", "working_set":64,
            "accesses":1000, "seed":42, "sequential_fraction":0.7},
  "config": {"cache_pages":16, "page_size_bytes":4096,
              "readahead_pages":2, "policy":"lru"},
  "sweep_cache_pages": [4, 8, 16, 32]
}
```

Trace replay uses `{"type":"replay","pages":[0,1,2,1]}`. Without a sweep, provide `config` and the output contains one `metrics` object. A sweep applies the same trace and policy, page size, and readahead setting at each requested cache size. Synthetic generation uses a fixed SplitMix64 generator, so identical JSON yields identical results.

Run tests offline with `cargo test --manifest-path projects/page-cache-workload-sim/Cargo.toml --offline`, and strict linting with `cargo clippy --manifest-path projects/page-cache-workload-sim/Cargo.toml --all-targets --offline -- -D warnings`.
