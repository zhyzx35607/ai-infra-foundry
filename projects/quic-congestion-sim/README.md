# QUIC congestion-control simulator

This standalone Rust crate models packet serialization over a shared bottleneck, propagation delay, deterministic RTT jitter and seeded packet loss. Flows use Reno or a CUBIC-style window-growth rule, paced transmission, delayed ACKs, congestion response, and timeout retransmission. The event queue is capped at two million events.

## Commands

```sh
cargo test --manifest-path projects/quic-congestion-sim/Cargo.toml
cargo clippy --manifest-path projects/quic-congestion-sim/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- generate 321 > /tmp/quic.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- run /tmp/quic.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- benchmark > /tmp/benchmark-a.jsonl
cargo run --quiet --manifest-path projects/quic-congestion-sim/Cargo.toml -- benchmark > /tmp/benchmark-b.jsonl
cmp /tmp/benchmark-a.jsonl /tmp/benchmark-b.jsonl
```

The benchmark emits four JSON records for low latency, high latency, lossy, and four-flow bottleneck-sharing workloads. Every record has `schema_version: 1`, per-flow throughput and goodput, mean RTT, retransmissions, and Jain fairness. The seed defaults to 321 and can be selected with `benchmark <label> <seed>`.

## JSONL format

The first non-flow line is one scenario header. Each later line declares a flow. Policies are `reno` and `cubic`.

```jsonl
{"seed":321,"duration_ms":5000,"bandwidth_mbps":25.0,"base_rtt_ms":50,"jitter_ms":8,"loss_ppm":1000,"ack_every":2,"ack_delay_ms":15,"queue_packets":80}
{"id":1,"policy":"reno","start_ms":0}
{"id":2,"policy":"cubic","start_ms":100}
```
