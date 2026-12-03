# TCP RTO Simulator

A deterministic event-driven simulator for TCP retransmission workloads. Each flow shares one SRTT/RTTVAR estimator and current backoff RTO, while each segment has an independent pending timer. It learns from acknowledged first transmissions (Karn's rule suppresses ambiguous retransmission samples), rounds timer deadlines to configured granularity, clamps RTO bounds, applies exponential timeout backoff, and attributes ACKs arriving after timeout as spurious-timeout cases. `end_ms` provides a finite simulation horizon for unresolved losses.

Scenarios are JSON with strict unknown-field rejection. Times are absolute milliseconds; `delayed_ack_ms` shifts the ACK event from `ack_ms`, and an ACK at the exact timeout deadline wins the deterministic tie. `null` ACKs model unresolved loss. For example:

```json
{
  "config": { "min_rto_ms": 100, "granularity_ms": 10, "end_ms": 10000 },
  "flows": [{
    "id": "api",
    "segments": [
      { "send_ms": 0, "ack_ms": 40 },
      { "send_ms": 100, "ack_ms": 140, "delayed_ack_ms": 20 },
      { "send_ms": 200, "ack_ms": null }
    ]
  }]
}
```

Config defaults are alpha 0.125, beta 0.25, minimum RTO 200 ms, maximum RTO 60000 ms, timer granularity 1 ms, and horizon 120000 ms. Input is capped at 1 MiB, 256 flows, 4096 segments, and 16384 processed events.

```sh
cargo test --manifest-path projects/tcp-rto-simulator/Cargo.toml --offline
cargo clippy --manifest-path projects/tcp-rto-simulator/Cargo.toml --all-targets --all-features --offline -- -D warnings
cargo run --manifest-path projects/tcp-rto-simulator/Cargo.toml --offline -- projects/tcp-rto-simulator/fixtures/loss-burst.json
```

The CLI reads a scenario file or standard input and emits deterministic JSON containing per-flow transmission/timeout metrics and an event timeline. Use `--no-timeline` for metrics only.
