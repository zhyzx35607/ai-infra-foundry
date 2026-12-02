# QUIC qlog recovery analyzer

An offline analyzer for newline-delimited qlog event objects. It tracks sent packet numbers by packet-number space, applies acknowledgements and loss declarations, links retransmission metadata, and groups losses into recovery episodes. It does not parse packet frames or QPACK data.

Each input line has the shape `{"time":1.25,"name":"transport:packet_sent","data":{...}}`. Times must be finite and non-negative; a decreasing time is clamped to the preceding accepted time with a diagnostic. Packet events use `packet_number` (or `packet_number_sent`), optional `packet_number_space` (default `application_data`), and sent byte length in `bytes` or `raw.length`. Retransmission events may provide `old_packet_number`.

Run `cargo run --offline --manifest-path projects/quic-qlog-recovery-analyzer/Cargo.toml -- < trace.jsonl` for a deterministic JSON report. Use `--episode ID` to emit one episode and its event explanation, and `--max-line-bytes N` to change the per-record bound (default 1 MiB). Ingestion accepts at most one million events. Malformed, oversized, unsupported, and inconsistent records are reported as diagnostics where possible.

Validation: `cargo test --offline --manifest-path projects/quic-qlog-recovery-analyzer/Cargo.toml` and `cargo clippy --offline --manifest-path projects/quic-qlog-recovery-analyzer/Cargo.toml --all-targets -- -D warnings`.
