# Async Profile Merger

Reconstructs logical async task stacks from timestamped samples and task lifecycle events. Folded output separates running sample weight from elapsed suspended time. Stack rows and diagnostics are emitted deterministically.

## Input schema, version 1

The input is one JSON object. Timestamps use the document-wide `timestamp_unit` (`ns`, `us`, or `ms`). Sample `weight` is nanoseconds of running time and defaults to 1. A sample can name its task directly or rely on the active task associated with its thread at that timestamp.

```json
{
  "schema_version": 1,
  "timestamp_unit": "ns",
  "transitions": [
    {"timestamp": 0, "task_id": "request", "kind": "spawn", "task_name": "request"},
    {"timestamp": 10, "task_id": "request", "kind": "resume", "thread_id": "worker-1"},
    {"timestamp": 20, "task_id": "request", "kind": "suspend", "thread_id": "worker-1"},
    {"timestamp": 30, "task_id": "request", "kind": "resume", "thread_id": "worker-2"}
  ],
  "samples": [
    {"timestamp": 15, "thread_id": "worker-1", "frames": ["serve", "parse"], "weight": 5}
  ]
}
```

Transition kinds are `spawn`, `resume`, `suspend`, and `complete`. `parent_id` links a child task to its logical parent, and `task_name` labels its stack frame. `thread_id` on resume identifies the execution thread, allowing migration across resumes. Out-of-order transitions are replayed by timestamp with input order as the tie breaker and reported as diagnostics. Invalid transitions are diagnosed while processing continues when attribution remains possible.

Ingestion accepts at most 64 MiB and 1,000,000 combined records. A sample can contain at most 256 frames. Frame strings cannot be empty or contain semicolons, the folded-stack delimiter.

## Commands

```sh
cargo run --locked -- generate /tmp/profile.json --seed 42 --count 100
cargo run --locked -- merge /tmp/profile.json -o /tmp/folded.json
cargo run --locked -- summary /tmp/profile.json
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

`merge` emits `folded` rows with `running_ns`, `waiting_ns`, and sample counts, along with diagnostics and totals. Waiting rows end in `[suspended]`. `summary` emits only aggregate totals. `generate` creates reproducible nested async tasks with suspension, migration, and resumption.
