# HTTP/2 Frame Auditor

A dependency-light offline auditor for HTTP/2 frame byte streams. It incrementally decodes the 9-byte frame header and bounded payload, then checks stream-ID rules, reserved stream bits, selected control-frame lengths, initial SETTINGS, CONTINUATION sequencing, and frames following GOAWAY. It does not need a live server or decode HPACK.

Input can be binary from a file/stdin or whitespace/colon-separated hexadecimal (`--hex`). Output is deterministic JSON Lines: a `frame` object includes the absolute byte offset and header fields, each `diagnostic` carries its stable offset and code, and the final `summary` reports counts. Decoder limits are configurable with `--max-frame`, `--max-input`, and `--max-diagnostics`.

Built-in reproducible captures: `valid`, `truncated`, `oversized`, `stream-id`, `control-length`, `sequence`, and `reserved-bit`.

```sh
cargo run --manifest-path projects/http2-frame-auditor/Cargo.toml -- --generate valid
cargo run --manifest-path projects/http2-frame-auditor/Cargo.toml -- --generate sequence
cargo test --manifest-path projects/http2-frame-auditor/Cargo.toml
cargo clippy --manifest-path projects/http2-frame-auditor/Cargo.toml --all-targets --all-features -- -D warnings
```
