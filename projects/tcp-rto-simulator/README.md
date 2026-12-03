# TCP RTO Simulator

A deterministic event-driven simulator for per-flow TCP retransmission timers. It learns SRTT and RTTVAR from acknowledged first transmissions (Karn's rule suppresses ambiguous retransmission samples), rounds timer deadlines to configured granularity, clamps RTO bounds, applies exponential timeout backoff, and attributes ACKs arriving after timeout as spurious-timeout cases. `end_ms` provides a finite simulation horizon for unresolved losses.

Scenarios are JSON with strict unknown-field rejection. A flow contains segments with `send_ms`, optional `ack_ms` (`null` models a lost ACK/segment), and optional `delayed_ack_ms`. Config defaults are alpha 0.125, beta 0.25, minimum RTO 200 ms, maximum RTO 60000 ms, timer granularity 1 ms, and horizon 120000 ms. Input is capped at 1 MiB, 256 flows, 4096 segments, and 16384 scheduled events.

```sh
cargo test --manifest-path projects/tcp-rto-simulator/Cargo.toml --offline
cargo clippy --manifest-path projects/tcp-rto-simulator/Cargo.toml --all-targets --all-features --offline -- -D warnings
cargo run --manifest-path projects/tcp-rto-simulator/Cargo.toml --offline -- projects/tcp-rto-simulator/fixtures/loss-burst.json
```

The CLI reads a scenario file or standard input and emits deterministic JSON containing per-flow transmission/timeout metrics and an event timeline. Use `--no-timeline` for metrics only.
