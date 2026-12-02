# Token-Budgeted Inference Admission Controller

This Rust library atomically reserves token capacity for inference requests. A request reserves prompt tokens plus its maximum generation allowance. Admission enforces both a tenant token budget and maximum context size; positive `priority` values can use the full serving capacity while normal requests cannot consume capacity held by active priority reservations. Requests that cannot fit are queued or rejected according to policy. Completion releases unused generation allowance, and cancellation releases the full reservation. Both terminal operations are idempotent and utilization reports current, peak, active, completed, cancelled, and queued counts.

The CLI reads a JSON workload header (`budgets`, `capacity`, optional `policy`, and `requests`) followed by optional JSONL `complete` or `cancel` operations. It emits one outcome per request/operation and a final utilization record.

Run the project checks with:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```
