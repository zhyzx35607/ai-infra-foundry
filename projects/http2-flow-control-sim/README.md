# HTTP/2 Flow-Control Simulator

Run a built-in scenario with `cargo run --manifest-path projects/http2-flow-control-sim/Cargo.toml -- scenario competing`, or pass a JSONL workload with `run <path>`. The CLI writes one JSON object per line for every event, followed by a summary object. The summary includes delivered bytes, connection-window utilization, queued bytes, per-stream blocked time, starvation status, and delivery shares.

Workload JSONL begins with a configuration object. Supported settings are `connection_window`, `stream_window`, `chunk_size`, `starvation_after`, `seed`, `sender_policy`, `receiver_policy`, `scheduler`, and optional `generated` settings. Generated workloads accept `stream_count`, `min_bytes`, `max_bytes`, `max_arrival_tick`, `stall_count`, `max_stall_tick`, and `update_increment`. They create odd-numbered client streams and seeded window updates that model stalls; the seed drives sizes, arrival times, and stall timing. Explicit JSONL action lines can be mixed with generated actions. Use `run <path> --seed <u64>` to override the configured seed. Set sender policy to `greedy` or `bounded_burst`, receiver policy to `manual` or `immediate`, and scheduler to `round_robin`, `lowest_id`, or `highest_id`. Actions are ordered by timestamp and input order for deterministic ties. `consume` acknowledges bytes delivered to that stream, and `window_update` increments a stream window or the connection window when `stream_id` is omitted. Updates that exceed the HTTP/2 maximum window and acknowledgements beyond outstanding bytes are rejected.

The seeded fixture pins its value, making generated action and stall traces reproducible. Override its seed to explore other generated traces.

Reproduce the seeded multi-stream fixture twice and compare summary JSON objects:

```sh
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > /tmp/http2-run-a.jsonl
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > /tmp/http2-run-b.jsonl
tail -n 1 /tmp/http2-run-a.jsonl
cmp /tmp/http2-run-a.jsonl /tmp/http2-run-b.jsonl
```
