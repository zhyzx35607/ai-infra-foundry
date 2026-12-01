# Async Profile Analyzer

Analyze timestamped JSONL traces to reconstruct task spans, await dependencies, and resource waits. The report separates per-task runnable, await, and resource-wait time; summarizes resource contention; gives a dependency critical path; and emits structured diagnostics for malformed graph or span relationships.

Each input line is a flat object with `timestamp` (unsigned nanoseconds), `task` (nonempty identifier), `kind`, and any kind-specific fields. Supported kinds are `spawn` (`parent`, nullable), `start`, `finish`, `await_start`/`await_end` (`target`), and `resource_wait`/`resource_acquire`/`resource_release` (`resource`). Input timestamps must be nondecreasing. Events are read incrementally with a 1 MiB line bound.

```sh
cargo run --manifest-path projects/async-profile-analyzer/Cargo.toml -- trace.jsonl
cargo run --manifest-path projects/async-profile-analyzer/Cargo.toml -- --generate contention > /tmp/contention.jsonl
cargo run --manifest-path projects/async-profile-analyzer/Cargo.toml -- --generate await-cycle | cargo run --manifest-path projects/async-profile-analyzer/Cargo.toml -- -
```

The built-in deterministic workloads cover a contended resource, a long resource queue wait, and an unresolved await cycle. Timestamps are integer nanoseconds; durations are derived from paired wait events. Critical-path accumulation uses runnable and resource-wait time for each task plus explicit await dependency edges, avoiding counting an awaited task's runtime twice.
