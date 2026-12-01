# Bounded Queue Lab

A dependency-free Rust laboratory comparing a bounded mutex FIFO with a bounded MPMC
sequence-number ring. Both APIs are nonblocking: push returns `Full(value)` or
`Closed(value)`, pop returns `None` when it observes empty, and close rejects later pushes
while allowing already-published items to drain. Capacity zero and allocations beyond
Rust's representable allocation bounds are rejected.

The ring uses one monotonically wrapping position per enqueue/dequeue and a sequence number
per slot. A producer reserves a position with a relaxed CAS, writes its value, then releases
the slot sequence; a consumer acquires that sequence before reading and releases the slot
for the next cycle. Acquire/release on `closed` makes close observable. Reservation CAS is
relaxed because it only grants unique positions; slot sequence operations synchronize the
payload. This algorithm is lock-free under the usual atomic progress assumptions, but a
thread paused after reserving a position can temporarily impede progress at that position.
Positions are bounded to keep signed sequence differences unambiguous.

Run the deterministic seeded correctness workload and compare queue implementations:

```sh
cargo test --manifest-path projects/bounded-queue-lab/Cargo.toml
cargo run --release --manifest-path projects/bounded-queue-lab/Cargo.toml -- stress --capacity 17 --producers 4 --consumers 3 --ops 10000 --seed 42
cargo run --release --manifest-path projects/bounded-queue-lab/Cargo.toml -- bench --capacity 64 --producers 2 --consumers 2 --ops 20000 --seed 42
cargo clippy --manifest-path projects/bounded-queue-lab/Cargo.toml --all-targets -- -D warnings
```

The stress workload assigns each producer a deterministic contiguous sequence, checks exact
delivery (no loss or duplicates), and checks each producer's FIFO order. The benchmark
starts all workers together, records consumer-side dequeue latency, and prints configuration,
completed operation count, throughput, and p50/p95/p99 latency for both implementations.
`--capacity`, `--producers`, `--consumers`, `--ops`, and `--seed` are configurable. The seed
is recorded for reproducibility; workloads are deterministic and do not use randomized
payload generation.
