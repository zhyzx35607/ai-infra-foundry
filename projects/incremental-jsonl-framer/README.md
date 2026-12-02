# Incremental JSONL Framer

This crate frames LF-delimited byte streams without depending on read boundaries. `JsonlFramer` validates each complete record as UTF-8, accepts CRLF by removing the CR from the returned record payload, and reports absolute byte offsets. Oversized and invalid UTF-8 records produce structured errors. The explicit `SkipRecord` recovery policy resumes at the byte following the next LF.

`read_jsonl` is a synchronous backpressure-aware adapter. It uses a fixed-size read buffer, emits events before reading again, and retains at most the configured record limit in the framer. The caller controls retained event memory through its callback.

Run validation and lint checks from this directory:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Run the generated-stream benchmark with:

```sh
cargo run --release --locked --bin jsonl-framer-bench -- --records 1000000 --record-bytes 96 --chunk-size 65536 --malformed-every 10000
```

The benchmark reports valid records per second, MiB per second, recovered malformed records, and peak retained record-buffer length.
