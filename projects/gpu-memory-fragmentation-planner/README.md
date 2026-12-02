# GPU memory fragmentation planner

Replay a bounded JSONL allocation trace against deterministic first-fit and best-fit allocators. The simulator applies power-of-two alignment, splits free extents, coalesces adjacent extents on free, and reports total free bytes separately from the largest allocatable block. Failed requests leave allocator state unchanged.

Each nonblank trace line is one JSON object:

```jsonl
{"op":"alloc","id":"weights","size":4096,"alignment":256}
{"op":"free","id":"weights"}
```

IDs must be unique while live; sizes and alignments must be positive, and alignment must be a power of two. Input is limited to 16 MiB and one million events. Device capacity defaults to 8 GiB and can be supplied as the second argument.

```sh
cargo run --offline --manifest-path projects/gpu-memory-fragmentation-planner/Cargo.toml -- trace.jsonl 1073741824
cargo run --offline --manifest-path projects/gpu-memory-fragmentation-planner/Cargo.toml -- --generate 1048576 42 1000
```

The generated workload is deterministic for a given seed and arguments. Output is a JSON array with one report per policy and per-event utilization, total-free, largest-block, fragmentation, peak-use, and cumulative allocation-failure metrics.
