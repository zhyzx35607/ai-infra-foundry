# WASM Replay Auditor

Offline bounded analyzer for JSONL host-call traces. Imports metadata is a JSON array of `{ "module": "env", "name": "clock_now", "seeded": false }`; each trace line has `module`, `name`, optional `args`, `result`, and numeric `offset` fields. The library detects likely clock, randomness, filesystem, and network dependencies, marks explicitly seeded imports deterministic, rejects calls absent from metadata, and reports the first replay divergence by call identity/order, arguments, result, or sequence length.

```sh
cargo test --manifest-path projects/wasm-replay-auditor/Cargo.toml --offline
cargo run --manifest-path projects/wasm-replay-auditor/Cargo.toml -- imports.json trace.jsonl replay.jsonl --max-bytes 16777216 --max-line 262144 --max-calls 200000
```

The CLI emits compact JSON with stable field ordering and no timestamps. Defaults are 16 MiB total trace bytes, 256 KiB per line, and 200,000 calls. Parsing is bounded before JSON decoding; malformed input and limit errors go to stderr with exit status 2. Stable finding codes include `NONDETERMINISTIC_IMPORT`, `UNDECLARED_IMPORT_CALL`, and `REPLAY_DIVERGENCE`.
