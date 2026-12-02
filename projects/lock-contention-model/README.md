# Lock contention model

Deterministic, seeded discrete-event model for mutex and reader-writer lock workloads. Time is measured in integer ticks. The generator supports uniform inter-arrival spacing, periodic bursts, reader/writer ratios, and inclusive uniform critical-section durations.

Run the comparison benchmark from this directory with `cargo run --release -- --ops 10000 --seed 7 --writers 25 --arrival 1 --hold-min 2 --hold-max 12 --burst-every 100 --burst-size 10 --burst-interval 0`. Every invocation emits three JSONL scenario records for the requested configuration, a mutex baseline, and a writer-preferred rwlock baseline. Metrics include completion count, utilization, throughput per tick, overall and per-class wait percentiles, max wait, and starvation counts. Utilization is aggregate lock-time divided by elapsed time, so concurrent reader occupancy can exceed 1. Starvation is defined as a wait exceeding one tenth of simulated elapsed time.

Choose `--lock mutex|rwlock`, `--fairness fifo|reader|writer`, and `--bounded-wait N` to configure a scenario. FIFO never lets later readers pass a waiting writer. Reader preference admits waiting readers while readers are active. Writer preference blocks new reader admission when a writer queues. `bounded-wait` caps the reader batch admitted ahead of a queued writer. Invalid workload inputs fail explicitly.

Run checks with `cargo test` and `cargo clippy --all-targets -- -D warnings`.
