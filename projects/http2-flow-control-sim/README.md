# HTTP/2 Flow-Control Simulator

This crate models outbound HTTP/2 DATA scheduling against shared connection and per-stream send windows. It is a deterministic discrete-tick model for diagnosing flow-control stalls, competing streams, receiver backpressure, and scheduler fairness without a live peer.

Run a built-in scenario with `cargo run --manifest-path projects/http2-flow-control-sim/Cargo.toml -- scenario competing`, or pass a JSONL workload with `run <path>`. JSONL input has one configuration object followed by zero or more action objects. The CLI emits one JSON object per event and ends with a `record: "summary"` object; event sequence numbers and before/after window values make traces directly reconcilable.

Configuration fields are `connection_window`, `stream_window`, `chunk_size`, `starvation_after`, optional `horizon_ticks`, `seed`, `sender_policy`, `receiver_policy`, `scheduler`, and optional `generated`. The windows default to 65535, the DATA chunk defaults to 16384, and the simulation is bounded to 1024 streams, 50000 actions, 250000 trace events, 1 GiB of ticks, and the HTTP/2 31-bit maximum window. `chunk_size` cannot exceed the HTTP/2 maximum frame payload (16777215).

Sender policy is `greedy` (repeat rounds until all runnable streams block) or `bounded_burst` (one scheduling round per action tick). Scheduler is `round_robin`, `lowest_id`, or `highest_id`. Receiver policy is `manual`, where `consume` and `window_update` actions are explicit, or `immediate`, where each received frame is consumed and both stream and connection credit are returned. An explicit `receiver_stall` stops application consumption; DATA may continue until flow-control credit runs out. `receiver_resume` restarts consumption, and the `immediate` policy then consumes outstanding bytes and returns credit.

Actions use `at` for an absolute tick and are processed in input order when timestamps tie; the sender runs after all actions at that tick. Supported actions are:

```json
{"type":"add_stream","stream_id":1,"bytes":24000,"at":0}
{"type":"consume","stream_id":1,"bytes":8000,"at":4}
{"type":"window_update","stream_id":1,"increment":8000,"at":4}
{"type":"window_update","increment":8000,"at":4}
{"type":"receiver_stall","stream_id":1,"at":8}
{"type":"receiver_resume","stream_id":1,"at":12}
{"type":"close","stream_id":1,"at":20}
```

A `window_update` with no `stream_id` targets the connection window. Updates must be positive and cannot overflow the HTTP/2 maximum. A `consume` action must not exceed that stream's in-flight DATA. Stream IDs must be unique positive 31-bit values within a workload. A configured `horizon_ticks` includes the final action tick and holds the system there for measuring blocked time and queue growth. By default the horizon is the last action tick.

Generated workloads accept `stream_count`, `min_bytes`, `max_bytes`, `max_arrival_tick`, `stall_count`, and `max_stall_tick`. They create odd-numbered streams and deterministic non-overlapping receiver stall/resume pairs from the configured seed. `run <path> --seed <u64>` overrides the seed. Explicit JSONL actions can be mixed with generated arrivals.

The summary reports offered, sent, delivered, in-flight, and queued bytes; delivered bytes reconcile with `sent_bytes = delivered_bytes + in_flight_bytes`, and `offered_bytes = sent_bytes + total_queued_bytes`. It also reports cumulative connection and stream credit utilization, delivery ratio, Jain fairness across streams, blocked time split by connection or stream window, starvation, average queue depth, and maximum queue depth. A zero-delivery workload has a fairness index of 1.0.

Run the checks with:

```sh
cargo test --manifest-path projects/http2-flow-control-sim/Cargo.toml
cargo clippy --manifest-path projects/http2-flow-control-sim/Cargo.toml --all-targets -- -D warnings
```

The seeded multi-stream fixture pins seed `20270105`. This command runs the fixture twice, checks byte-identical JSONL traces and summaries, and verifies byte reconciliation:

```sh
set -eu
tmpdir=$(mktemp -d projects/http2-flow-control-sim/.fixture-run.XXXXXX)
trap 'rm -rf "$tmpdir"' EXIT
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > "$tmpdir/run-a.jsonl"
cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run projects/http2-flow-control-sim/scenarios/seeded-multistream.jsonl > "$tmpdir/run-b.jsonl"
cmp "$tmpdir/run-a.jsonl" "$tmpdir/run-b.jsonl"
python3 -c 'import json,sys; s=json.loads(open(sys.argv[1]).readlines()[-1]); assert s["offered_bytes"] == s["sent_bytes"] + s["total_queued_bytes"]; assert s["sent_bytes"] == s["delivered_bytes"] + s["in_flight_bytes"]; print(json.dumps(s, sort_keys=True))' "$tmpdir/run-a.jsonl"
```

An invalid connection update is rejected before simulation:

```sh
printf '%s\n' '{"connection_window":2147483647}' '{"type":"window_update","increment":1}' | cargo run --quiet --manifest-path projects/http2-flow-control-sim/Cargo.toml -- run /dev/stdin
```
