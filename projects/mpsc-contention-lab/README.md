# MPSC Contention Lab

A standalone, dependency-light benchmark for bounded multi-producer, single-consumer FIFO queues. The queue reports full immediately and returns ownership of the rejected item. `mutex` blocks on a standard mutex, while `spin` uses `try_lock` with a CPU spin hint. Both strategies share the same bounded queue semantics.

The runner creates deterministic payload bytes from SplitMix64 streams derived from the supplied seed and producer index. `steady` sends one operation after another. `burst` yields at fixed burst boundaries. The consumer can be paced with `--consumer-pause-us`. `--backpressure drop` records full attempts as dropped, while `block` retries them and reports retry counts.

The JSON output has `schema_version: 1`, queue and workload configuration, accepted/consumed/dropped/retried totals, peak occupancy, per-producer fairness counts, and a fixed 16-bucket pop-latency histogram. An upper bound of `null` denotes the overflow bucket. Every run checks accepted equals consumed, requested equals accepted plus dropped, and peak occupancy does not exceed capacity.

```sh
cargo test --manifest-path projects/mpsc-contention-lab/Cargo.toml
cargo clippy --manifest-path projects/mpsc-contention-lab/Cargo.toml --all-targets -- -D warnings
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --strategy mutex --capacity 64 --producers 1 --ops 10000 --seed 42
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --strategy spin --capacity 64 --producers 16 --ops 50000 --seed 42 --backpressure block
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --capacity 32 --producers 4 --ops 10000 --seed 42 --consumer-pause-us 50 --backpressure block
cargo run --release --manifest-path projects/mpsc-contention-lab/Cargo.toml -- --capacity 128 --producers 8 --ops 20000 --seed 42 --pattern burst --burst-size 64
```
