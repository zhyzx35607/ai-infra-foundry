# gRPC Deadline Budget Analyzer

Reads one JSON event per line from stdin and emits one deterministic JSON summary. Timestamps and deadlines are integer nanoseconds on a shared monotonic clock. Event objects use `type` (`start`, `attempt`, `complete`, `deadline`), `call_id`, and the fields shown below.

```json
{"type":"start","call_id":"frontend","ts_ns":0,"deadline_ns":500000000}
{"type":"start","call_id":"backend","parent_id":"frontend","ts_ns":1000000,"deadline_ns":500000000}
{"type":"attempt","call_id":"backend","attempt":1,"ts_ns":2000000}
{"type":"complete","call_id":"backend","ts_ns":3000000}
```

Findings include monotonicity and impossible-sequence errors, deadline propagation and exhaustion, and parent fan-out above 32 children. Evidence paths identify the call ancestry (and children for fan-out). The analyzer retains at most 100,000 events; exceeding that limit returns a bounded trace-limit finding.

```sh
cargo run --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml < trace.jsonl
cargo fmt --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml -- --check
cargo test --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml
```
