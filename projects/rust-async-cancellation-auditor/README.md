# Rust Async Cancellation Auditor

A bounded static analyzer for Rust async source. It parses with `syn`, limits the number of source files and visited syntax nodes, and emits stable JSON with rule IDs, confidence, and byte-column spans. Each async function records a bounded source-ordered flow event sequence for awaits, recognized mutations, and guard scope ends. Findings include `flow_location`, the event index of the suspension point. `ASYNC001` flags synchronous lock/borrow guards that remain in scope at an await. `ASYNC002` flags recognized mutations before a later await, where cancellation can leave work partially complete. These are conservative review signals, not proofs of unsoundness.

```sh
cargo test --manifest-path projects/rust-async-cancellation-auditor/Cargo.toml
cargo clippy --manifest-path projects/rust-async-cancellation-auditor/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/rust-async-cancellation-auditor/Cargo.toml -- projects/rust-async-cancellation-auditor/fixtures
```

The CLI accepts `--max-files N` and `--max-nodes N`; defaults are 256 and 100000. Output findings are sorted by path, function, await column and rule for reproducibility.
