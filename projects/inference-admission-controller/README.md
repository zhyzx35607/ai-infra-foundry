# Token-Budgeted Inference Admission Controller

This Rust library replays inference requests against serving capacity, a bounded waiting queue, reserved capacity, deadlines, and per-tenant token budgets. It charges prompt tokens plus maximum generation tokens at admission and releases usage when simulated work finishes.

The JSONL input has one `config` record followed by `request` records. Requests are processed by arrival time, with input order breaking ties. A request may include `priority: true` to use reserved serving capacity. Decisions report acceptance, deferral for a missed deadline, or rejection with a reason.

Run the representative workload from the project directory with:

```sh
cargo run --quiet --bin admission-workload < fixtures/representative.jsonl
cargo test
cargo clippy --all-targets -- -D warnings
```
