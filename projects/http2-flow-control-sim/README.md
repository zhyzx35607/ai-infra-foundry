# HTTP/2 Flow-Control Simulator

Run a built-in scenario with `cargo run --manifest-path projects/http2-flow-control-sim/Cargo.toml -- scenario competing`, or pass a JSONL workload with `run <path>`. The CLI writes one JSON object per line for every event, followed by a summary object. The summary includes delivered bytes, connection-window utilization, queued bytes, per-stream blocked time, starvation status, and delivery shares.

Workload JSONL begins with a configuration object. Supported settings are `connection_window`, `stream_window`, `chunk_size`, `starvation_after`, `seed`, `sender_policy`, `receiver_policy`, and `scheduler`. Set sender policy to `greedy` or `bounded_burst`, receiver policy to `manual` or `immediate`, and scheduler to `round_robin`, `lowest_id`, or `highest_id`. Remaining lines are actions. Actions are ordered by timestamp and original input order for deterministic ties. Stream IDs must be valid client-initiated odd IDs. `consume` acknowledges bytes delivered to that stream, and `window_update` increments a stream window or the connection window when `stream_id` is omitted. Updates that exceed the HTTP/2 maximum window and acknowledgements beyond outstanding bytes are rejected.

Seeds are included in workload configuration and the seeded fixture pins its value, making the workload metadata reproducible alongside the deterministic action schedule.

Reproduce the seeded multi-stream fixture twice and compare summary JSON objects:

```sh
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > /tmp/http2-run-a.jsonl
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > /tmp/http2-run-b.jsonl
tail -n 1 /tmp/http2-run-a.jsonl
cmp /tmp/http2-run-a.jsonl /tmp/http2-run-b.jsonl
```
