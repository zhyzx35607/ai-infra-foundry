# Logical Clock Toolkit

A standalone Rust library and `hlc-replay` JSONL CLI for hybrid logical clocks (HLCs), deterministic event-stream merging, and reproducible traces. HLC physical values are caller-supplied integer time units; the library never reads the wall clock.

`HybridClock::tick` and `receive` implement checked HLC transitions. Physical-time rollback advances the logical component, remote timestamps are merged using the standard max-physical cases, and logical exhaustion is an explicit error. `NodeId` rejects empty, overlong, and control-character identities. Timestamp ordering is `(physical, logical, node)`.

`merge_streams` performs a deterministic k-way merge, always consuming each stream's head before its next event. Equal physical and logical components among simultaneously available heads are counted as ambiguous; node and stream identifiers provide deterministic tie breaks. Each input stream must have one identity and contiguous sequence numbers.

Replay accepts one JSON object per line, each with `version: 1` and a `record`. Supported records are `{"op":"tick","now":N}`, `{"op":"receive","now":N,"remote":{...timestamp...}}`, and `{"op":"event","stream":"id","sequence":N,"value":...}`. Event records take the clock's latest timestamp. Run `cargo run --manifest-path projects/logical-clock-toolkit/Cargo.toml --bin hlc-replay -- node-a projects/logical-clock-toolkit/traces/rollback.jsonl`; omit the path to read stdin. Output includes clock transitions and merged events.

Run tests and lint with:

```sh
cargo test --manifest-path projects/logical-clock-toolkit/Cargo.toml
cargo clippy --manifest-path projects/logical-clock-toolkit/Cargo.toml --all-targets -- -D warnings
```
