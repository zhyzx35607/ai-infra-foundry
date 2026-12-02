# Linux page-cache workload simulator

A deterministic, unprivileged simulator for logical page-cache traces. It models demand page reads, configurable sequential readahead, bounded LRU or clock-style replacement, and writeback events from write-marked replay traces. Metrics include hit ratio, prefetched-use ratio, read amplification, writeback events, fetched and demand bytes, eviction rate, working-set size, and cache pressure.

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

Trace replay uses `{"type":"replay","pages":[0,1,2,1]}`. To include writes, use `{"type":"replay_writes","pages":[0,1,2],"writes":[true,false,true]}`. Eight distinct dirty pages trigger one writeback event. Without a sweep, provide `config` and the output contains one `metrics` object. `sweep_cache_pages` and `sweep_policies` can be combined, with results for each cache-size and LRU/clock combination. Synthetic generation uses a fixed SplitMix64 generator, so identical JSON yields identical results.

The CLI caps JSON requests at 64 MiB. The library's `read_trace_lines` function ingests one unsigned page ID per line and rejects traces over one million pages or lines over 32 MiB.

Run tests offline with `cargo test --manifest-path projects/page-cache-workload-sim/Cargo.toml --offline`, and strict linting with `cargo clippy --manifest-path projects/page-cache-workload-sim/Cargo.toml --all-targets --offline -- -D warnings`.
