# Linux Socket Memory Planner

This planner estimates memory and queue pressure from connection classes, traffic rates, bounded bursts, effective socket-buffer caps, and explicit kernel-accounting assumptions. It complements process-level resource planning with estimates for queued socket payload and per-socket/per-segment overhead. The results are deterministic planning estimates, not measurements or a substitute for checking a target kernel.

## Model

All byte and rate inputs are unsigned integers. The schema rejects unknown fields, fractional or negative quantities, unsupported protocols, duplicate or empty class names, zero observation windows, zero segment payload sizes, and checked arithmetic overflow. Every class selects its TCP- or UDP-specific socket and segment accounting assumptions, so protocol mix changes both per-connection memory estimates and aggregate capacity.

`send_buffer_bytes` and `receive_buffer_bytes` are effective per-socket queue caps. They are not transformed from requested `SO_SNDBUF` or `SO_RCVBUF` values because Linux applies kernel- and configuration-specific rules to those settings. For each direction, baseline backlog is the positive difference between arrivals and service over `observation_window_ms`. Positive net arrival rates round up to whole bytes; service surplus rounds down. The burst window is placed at the end of the observation window, where bounded extra bytes arrive uniformly alongside the normal traffic rate. The estimator splits the observation interval, applies service to both baseline and burst traffic, and reports the peak of the pre-burst and post-burst backlog. Queue payload is capped at the effective buffer limit. The report identifies a cap shortfall separately from aggregate queue-budget pressure: send-side saturation may cause backpressure, while receive-side saturation can lead to dropped data depending on the protocol and application.

Charged queue memory is occupied payload plus `ceil(payload / segment_payload_bytes) * skb_overhead_bytes`, using the assumptions for that connection's protocol. Every connection also charges its protocol's `per_socket_bytes`, including idle connections. These explicit assumptions approximate kernel accounting; they do not model allocator rounding, TCP autotuning, shared pages, or transient kernel-version-specific structures. Queue budgets apply to occupied payload bytes; the socket-memory budget applies to all estimated socket and queued memory.

The report includes each original class input beside its estimate so rates, protocol, buffers, and burst assumptions remain auditable. The sensitivity report ranks the three aggregate budgets by the maximum total connection count at the workload's current class mix. It scales the mix proportionally using the exact aggregate per-connection average and rounds down. A configured-buffer cliff is reported per class and direction when estimated demand exceeds that socket's effective cap. Such a per-socket cap is reported separately because adding or removing connections does not change its per-connection shortfall.

## Run

```sh
cargo run --offline --manifest-path projects/linux-socket-memory-planner/Cargo.toml -- \
  --input projects/linux-socket-memory-planner/fixtures/many-idle.json
```

The CLI reads one JSON workload and writes a machine-readable JSON report to stdout. Use `--output PATH` to write the report to a file; `--help` lists the options.

## Workload schema

```json
{
  "schema_version": 1,
  "name": "example",
  "observation_window_ms": 1000,
  "budgets": {
    "socket_memory_bytes": 16777216,
    "send_queue_bytes": 5242880,
    "receive_queue_bytes": 5242880
  },
  "accounting": {
    "tcp": {
      "per_socket_bytes": 1536,
      "skb_overhead_bytes": 384,
      "segment_payload_bytes": 16384
    },
    "udp": {
      "per_socket_bytes": 768,
      "skb_overhead_bytes": 256,
      "segment_payload_bytes": 1200
    }
  },
  "classes": [{
    "name": "slow-readers",
    "protocol": "tcp",
    "connections": 100,
    "send_buffer_bytes": 65536,
    "receive_buffer_bytes": 131072,
    "send_rate_bytes_per_second": 131072,
    "receive_rate_bytes_per_second": 8192,
    "send_service_bytes_per_second": 65536,
    "receive_service_bytes_per_second": 8192,
    "burst_window_ms": 250,
    "send_burst_bytes": 0,
    "receive_burst_bytes": 8192
  }]
}
```

Fixtures contrast 100,000 mostly idle TCP connections, bursty receive consumers, and asymmetric send pressure. Check their deterministic estimates and validation behavior with:

```sh
cargo test --manifest-path projects/linux-socket-memory-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/linux-socket-memory-planner/Cargo.toml --all-targets -- -D warnings
for fixture in projects/linux-socket-memory-planner/fixtures/*.json; do
  cargo run --quiet --offline --manifest-path projects/linux-socket-memory-planner/Cargo.toml -- --input "$fixture" >/dev/null
done
```
