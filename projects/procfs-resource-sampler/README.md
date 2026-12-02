# procfs-resource-sampler

A Linux procfs sampler that reads bounded process `stat`, `status`, and `io` files and emits interval diagnostics as JSON Lines. Each input line supplies a procfs root and PIDs, making fixtures deterministic and offline.

```sh
printf '%s\n' '{"root":"/proc","pids":[1,2]}' | cargo run --manifest-path projects/procfs-resource-sampler/Cargo.toml
```

Feed multiple requests in order to calculate deltas. The first observed sample has `first_sample` validity. Counter decreases, start-time identity changes, missing counters, and malformed `stat` records are classified explicitly. CPU values are process user plus system clock ticks. Memory fields are bytes, while unavailable memory values are JSON `null`.
