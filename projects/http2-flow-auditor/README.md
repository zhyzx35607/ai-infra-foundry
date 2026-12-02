# HTTP/2 Flow Auditor

`http2-flow-auditor` incrementally reads one direction of an HTTP/2 connection
and reconstructs its connection and stream send windows. DATA frames consume
the full payload length, including padding. SETTINGS_INITIAL_WINDOW_SIZE adjusts
all active stream windows, and WINDOW_UPDATE is checked for zero increments and
overflow. Truncated input, malformed lengths, invalid padding, underflow, and
observed DATA sends that exceed their available windows retain absolute byte
offsets.

Output is versioned JSON Lines. Frame records show the windows after processing,
finding records include their stable code and offset, stream records summarize
final state, and a summary record closes the report. The CLI reads fixed-size
chunks and bounds payload allocation with `--max-frame`, retained stream state
with `--max-streams`, total input with `--max-input`, and retained findings with
`--max-findings`.

```sh
cargo test --manifest-path projects/http2-flow-auditor/Cargo.toml
cargo clippy --manifest-path projects/http2-flow-auditor/Cargo.toml --all-targets --all-features -- -D warnings
cargo run --manifest-path projects/http2-flow-auditor/Cargo.toml -- --help
```
