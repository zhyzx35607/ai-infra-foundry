# Linux Futex Contention Attributor

Offline analyzer for bounded JSON Lines traces. Each record is a version 1 event with `timestamp_ns`, `thread`, `futex`, `operation` (`wait` or `wake`), and optional `stack` frames. Futex addresses and thread identifiers are strings so traces can preserve raw identifiers. Events are interpreted in input order; a wake is paired FIFO with one outstanding waiter on the same futex. Multiple eligible waiters produce an `ambiguous_wake` diagnostic because a trace without return/outcome events cannot identify which waiter the kernel actually released.

Run `cargo run --offline -- [TRACE.jsonl]` or pipe JSONL to stdin. Output is deterministic JSON with intervals, per-lock/per-thread wait percentiles, wake efficiency, convoy counts (adjacent waits of at least 1 ms), and diagnostics for unmatched wakes, incomplete waits, ambiguity, and timestamp regressions. Synthetic patterns are available through `--generate simple|convoy|wake-without-progress|incomplete`.

Input is limited to 64 KiB per line, 100,000 events, 128-byte identifiers/frames, and 128 stack frames per event. Run checks with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
