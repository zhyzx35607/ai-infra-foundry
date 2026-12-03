# QUIC congestion-control simulator

This self-contained Rust crate runs deterministic packet-level experiments over a shared bottleneck. It models paced Reno and CUBIC-style flows, packet serialization, propagation delay, seeded RTT jitter and loss, delayed acknowledgments, queue drops, packet-threshold loss detection, and exponentially backed-off timeout recovery. Event, work, flow, and packet-state limits bound resource use. A workload seed controls the simulator's deterministic pseudo-random loss and jitter sequence.

## Commands

Run these commands from the repository root.

```sh
cargo test --manifest-path projects/quic-congestion-sim/Cargo.toml
cargo clippy --manifest-path projects/quic-congestion-sim/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- generate --seed 321 > /tmp/quic.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- run /tmp/quic.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- benchmark --seed 321 > /tmp/benchmark-a.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- benchmark --seed 321 > /tmp/benchmark-b.jsonl
cmp /tmp/benchmark-a.jsonl /tmp/benchmark-b.jsonl
```

`generate` defaults to seed 321 and emits a JSONL scenario containing one Reno flow and one CUBIC flow. Pass `--seed N` to select another seed. `run` reads a scenario file and emits one JSON report.

`benchmark` emits five JSON records, one per line. The workloads cover high and low bandwidth at low latency, high latency, random loss, and four-flow bottleneck sharing. Each record identifies its workload, includes the parameters used, and reports both policies. Pass `--seed N` to reproduce a chosen workload sequence and `--duration-ms N` to change the run length. Identical inputs produce byte-identical output. Reports use `schema_version: 1` and include aggregate and per-flow throughput and goodput, mean RTT, retransmission and loss counts, congestion window, and Jain's fairness index.

## JSONL input

The first non-empty JSON object is the scenario header. Each subsequent object describes a flow. `policy` accepts `reno` or `cubic`; `start_ms` defaults to zero and `max_bytes` is optional. The scenario header requires `seed`, `duration_ms`, `bandwidth_mbps`, and `base_rtt_ms`. Optional settings are `jitter_ms`, `loss_ppm`, `ack_every`, `ack_delay_ms`, and `queue_packets`.

```jsonl
{"seed":321,"duration_ms":5000,"bandwidth_mbps":25.0,"base_rtt_ms":50,"jitter_ms":8,"loss_ppm":1000,"ack_every":2,"ack_delay_ms":15,"queue_packets":80}
{"id":1,"policy":"reno","start_ms":0}
{"id":2,"policy":"cubic","start_ms":100}
```

Loss and queue limits are deterministic for a given seed and event ordering. Throughput counts transmitted packet bytes, including retransmissions. Goodput counts unique bytes acknowledged by the receiver. Loss metrics count packets declared lost by packet-threshold detection or timeout. Jain's fairness index is calculated from per-flow goodput rates. ACKs share the configured propagation and jitter model, while serialization and queueing apply to data packets at the bottleneck.
