# mmap-workload-analyzer

Trace-driven model for memory-mapped file reads. It estimates page faults, cache hits and evictions, and prefetched pages that are evicted before use. Results are model estimates; actual kernel readahead and page-cache behavior varies by filesystem and workload.

Input is JSONL with `timestamp`, `file`, `offset`, and optional positive `length` (bytes). Events are sorted by timestamp with stable order for ties. Ingestion is capped at one million records by default.

```sh
cargo run --offline --manifest-path projects/mmap-workload-analyzer/Cargo.toml -- analyze trace.jsonl --page-size 4096 --cache-pages 128 --readahead 4 --replacement lru
cargo run --offline --manifest-path projects/mmap-workload-analyzer/Cargo.toml -- synthetic --pattern sequential --count 1000 --readahead 4
```

The cache is shared across files. LRU refreshes on hits; FIFO does not. Readahead fetches subsequent pages of the same file on a demand fault. JSON output contains aggregate counters and per-file attribution.
