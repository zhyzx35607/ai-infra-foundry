# Streaming CSV Query

An incremental byte-oriented CSV parser and bounded query executor. The parser retains only its current field and record, while execution reads fixed-size chunks and emits projected rows through a callback.

The parser supports commas and newlines inside quoted fields, doubled quotes, LF, CRLF split across input chunks, and EOF-terminated records. Invalid quoting and bare carriage returns are errors. Query plans select typed columns and can apply one typed comparison predicate. `MalformedPolicy::Skip` skips rows with conversion or width errors while counting them. `Abort` returns a row-numbered error.

Run `cargo test --manifest-path projects/streaming-csv-query/Cargo.toml` and `cargo clippy --manifest-path projects/streaming-csv-query/Cargo.toml --all-targets -- -D warnings`.

Run a reproducible synthetic benchmark with `cargo run --release --manifest-path projects/streaming-csv-query/Cargo.toml -- bench [rows] [width] [quote-rate-percent] [chunk-size]`. The corpus uses a fixed seed and reports throughput. Its generator materializes corpus data, so use smaller sizes when measuring the parser's streaming memory footprint independently.
