# Zstandard Frame Inspector

Offline, non-decompressing inspection of Zstandard frame headers, block boundaries, checksums, skippable frames, and seekable-format metadata. Parsing borrows the input and never allocates based on untrusted frame sizes; CLI input is capped before parsing.

```sh
cargo run --manifest-path projects/zstd-frame-inspector/Cargo.toml -- capture.zst --max-bytes 67108864 --max-frames 100000
cat capture.zst | cargo run --manifest-path projects/zstd-frame-inspector/Cargo.toml -- -
```

Output is deterministic JSON (schema version 1), with byte offsets and classified diagnostics. Payloads are only skipped by declared, checked boundaries; compressed data is never decoded.
