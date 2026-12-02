# Vector Clock Analyzer

Reads one event object per JSONL line. Each event requires a `clock` object mapping node names to nonnegative integer counters; `id` is optional. The CLI emits deterministic causal predecessors, concurrent event pairs, direct-edge witness paths, and line/event diagnostics. Set `MAX_NODES` (default 256) to cap distinct node names. Invalid JSON lines and malformed clocks are diagnosed and excluded from classifications.

```sh
cargo run --offline --manifest-path projects/vector-clock-analyzer/Cargo.toml < projects/vector-clock-analyzer/fixtures/mixed.jsonl
cargo test --offline --manifest-path projects/vector-clock-analyzer/Cargo.toml
cargo fmt --manifest-path projects/vector-clock-analyzer/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/vector-clock-analyzer/Cargo.toml --all-targets -- -D warnings
```
