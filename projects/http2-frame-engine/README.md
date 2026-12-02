# HTTP/2 Frame Engine

A bounded incremental decoder and connection-sequence auditor for captured HTTP/2 frame bytes. It has no network client and does not print frame payloads. Input can be split at any byte boundary; `finish()` reports a partial header or payload.

Run with `cargo run --release -- [--max-frame N] [--max-buffer N] [--max-input N] [--max-errors N] [FILE]`. With no file, bytes are read from stdin. Output is JSON Lines containing frame metadata and value-free diagnostic codes with offsets. The decoder stops before allocating a payload larger than either configured payload bound. SETTINGS_MAX_FRAME_SIZE changes the auditor's subsequent negotiated size threshold.

Run `cargo fmt --check`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo bench --bench decode --release` from this directory.
