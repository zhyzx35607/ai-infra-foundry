# gRPC Deadline Budget Analyzer

The analyzer reconstructs nested gRPC call trees from JSONL events. Timestamps and absolute deadlines use integer nanoseconds from one monotonic clock per trace. Each event has a `trace_id`, `at_ns`, and `call_id`.

```json
{"type":"call_start","trace_id":"trace-1","at_ns":0,"call_id":"frontend","parent_call_id":null,"service":"frontend","method":"/store/Get"}
{"type":"deadline","trace_id":"trace-1","at_ns":1,"call_id":"frontend","deadline_ns":120}
{"type":"call_start","trace_id":"trace-1","at_ns":10,"call_id":"inventory","parent_call_id":"frontend","service":"inventory","method":"/inventory/Lookup"}
{"type":"deadline","trace_id":"trace-1","at_ns":11,"call_id":"inventory","deadline_ns":120}
{"type":"attempt","trace_id":"trace-1","at_ns":15,"call_id":"inventory","number":1,"timeout_ns":80}
{"type":"attempt","trace_id":"trace-1","at_ns":80,"call_id":"inventory","number":2,"timeout_ns":50}
{"type":"completion","trace_id":"trace-1","at_ns":90,"call_id":"inventory","status":"OK"}
```

The event types are `call_start`, `deadline`, `attempt`, and `completion`. A child start links to its parent through `parent_call_id`. Deadline events carry absolute timestamps. An attempt may include its configured `timeout_ns`, which the analyzer compares with the remaining effective deadline budget. Completion status uses a standard gRPC status name such as `OK`, `UNAVAILABLE`, or `DEADLINE_EXCEEDED`.

Findings include missing deadline propagation, deadline amplification, retry timeouts that exceed remaining budget, calls completed after their effective deadline, excessive direct-child fan-out, monotonic timestamp regressions, and impossible event sequences. Retry findings include exact `remaining_budget_ns` and a root-to-call `evidence_path`. Findings are sorted by trace, call, code, timestamp, and detail. The final JSONL record summarizes trace, event, call, and finding counts.

Run from a file or standard input:

```sh
cargo run --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml -- \
  --input projects/grpc-deadline-budget-analyzer/fixtures/nested_retry.jsonl \
  --max-fanout 32
cargo run --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml < trace.jsonl
```

Input is bounded by line size, total event count, trace count, events per trace, calls per trace, and call depth. The limits can be changed with `--max-line-bytes`, `--max-total-events`, `--max-traces`, `--max-events-per-trace`, `--max-calls-per-trace`, and `--max-depth`. A per-trace bound produces a deterministic limit finding and truncates that trace. Invalid JSONL and global limit violations are reported as CLI errors.

Run formatting, lint, and behavioral tests with:

```sh
cargo fmt --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml -- --check
cargo clippy --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml --offline --all-targets -- -D warnings
cargo test --manifest-path projects/grpc-deadline-budget-analyzer/Cargo.toml --offline
```
