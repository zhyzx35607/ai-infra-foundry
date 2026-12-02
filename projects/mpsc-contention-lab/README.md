# MPSC Contention Lab

A standalone, dependency-free benchmark for bounded multi-producer, single-consumer FIFO queues. `Queue<T>` selects a blocking `mutex` lock or a `spin` strategy that repeatedly attempts the same mutex with a CPU spin hint. `try_push` never waits for space: it returns `PushError::Full(T)` with ownership of the rejected value. The runner layers explicit `drop` or retry-until-accepted (`block`) backpressure on this API.

The workload uses one SplitMix64 stream per producer, derived from `--seed` and producer index, to generate payload bytes reproducibly. Scheduling and wall-clock timings naturally depend on the host. `steady` attempts each operation in sequence; `burst` yields between fixed-size groups. `--consumer-pause-us` adds a delay after each consumed item. The latency histogram measures enqueue-to-dequeue queue wait, with 15 fixed upper bounds in nanoseconds and a final `null` overflow bucket.

Each invocation emits one JSON object with `schema_version: 1`, configuration, elapsed time and throughput, aggregate accepted/consumed/dropped/retry counts, peak and average sampled occupancy, the fixed latency histogram, and per-producer requested/accepted/acceptance-ratio/dropped/retry counts. Average occupancy is sampled after successful queue operations and consumer polling, so it is a workload indicator rather than a time-weighted occupancy. In `drop` mode, full attempts increment dropped counts. In `block` mode, full attempts retry until accepted and increment blocked retry counts. It checks accepted equals consumed, requested equals accepted plus dropped, and peak occupancy does not exceed capacity before emitting the report.

```sh
cargo test --manifest-path projects/mpsc-contention-lab/Cargo.toml
cargo clippy --manifest-path projects/mpsc-contention-lab/Cargo.toml --all-targets -- -D warnings
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --strategy mutex --capacity 64 --producers 1 --ops 10000 --seed 42 --backpressure block
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --strategy spin --capacity 64 --producers 16 --ops 50000 --seed 42 --backpressure block
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --capacity 32 --producers 4 --ops 10000 --seed 42 --consumer-pause-us 50 --backpressure block
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --capacity 128 --producers 8 --ops 20000 --seed 42 --pattern burst --burst-size 64 --backpressure block
```
