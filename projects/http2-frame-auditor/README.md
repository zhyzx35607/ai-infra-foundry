# HTTP/2 frame auditor

A bounded Rust decoder and state auditor for one direction of an HTTP/2 byte stream. The decoder accepts fragmented input, checks the 24-bit length before retaining payload bytes, enforces an input budget, and reports stable JSONL diagnostics with offsets and stream IDs. The analyzer checks core stream IDs/lifecycle and control-frame shape constraints. Unknown extension frame types are retained and counted without interpretation.

Run `cargo run --manifest-path projects/http2-frame-auditor/Cargo.toml -- --jsonl capture.bin`; omit the file to read stdin. Limits can be set with `--max-frame`, `--max-input`, and `--max-streams`. Output records are `frame`, `finding`, then one aggregate `summary` record. The reserved stream-ID bit is masked for reporting and separately diagnosed. This intentionally models a single observed direction; peer-initiated even streams cannot be distinguished without endpoint role configuration.
