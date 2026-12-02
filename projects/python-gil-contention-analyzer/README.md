# Python GIL contention trace analyzer

Offline Rust CLI that reconstructs approximate GIL ownership from timestamped JSONL events and attributes wait, hold, handoff, runnable contention, and likely serialization intervals. It does not infer I/O state unless explicit scheduling/runnable events are present; runnable overlap is evidence of serialization, while unexplained gaps remain ambiguous.

Schema version 1 requires one JSON object per line with exactly `schema_version` (1), `timestamp_ns` (unsigned integer), `thread_id` (unsigned integer), and `event`. Events are `thread_start`, `thread_end`, `acquire`, `release`, `runnable`, `scheduled`, or `blocked`. `acquire` marks an acquisition attempt; if the GIL is held it contributes wait time. Missing ends are closed at the last observed timestamp and diagnosed. Clock regressions are retained as diagnostics and intervals are clamped to nonnegative durations.

Run `cargo run --manifest-path projects/python-gil-contention-analyzer/Cargo.toml -- [--max-bytes N] [--max-events N] [--from-ns N] [--to-ns N] [FILE|-]`; stdin is used by default. `--seed N [--count N]` produces a deterministic three-thread synthetic workload. Output is a deterministic JSON report with input/reconstruction diagnostics, per-thread wait and ownership percentiles, coverage estimates, process totals, and the highest-scoring contention intervals. Invalid, oversized, unsupported, regressing, or truncated input records are accounted for as diagnostics while valid records remain analyzable. Each JSONL record is capped at 64 KiB.

Run tests and strict lint with `cargo test --manifest-path projects/python-gil-contention-analyzer/Cargo.toml` and `cargo clippy --manifest-path projects/python-gil-contention-analyzer/Cargo.toml --all-targets -- -D warnings`.
