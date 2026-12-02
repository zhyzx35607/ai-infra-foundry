# gRPC Frame Inspector

Inspects the five-byte gRPC message envelope (compression flag plus big-endian body length). It does not decode protobuf payloads or perform decompression. Bodies are streamed past the parser; only up to `max_retained_bytes` are accounted as retained for each frame.

```sh
cargo run --manifest-path projects/grpc-frame-inspector/Cargo.toml -- inspect capture.bin
cargo run --manifest-path projects/grpc-frame-inspector/Cargo.toml -- inspect - --max-frame 1048576 --max-stream 16777216 --retain 0 < capture.bin
cargo run --manifest-path projects/grpc-frame-inspector/Cargo.toml -- generate sample.grpc --compressed payload.bin
```

JSON output uses schema version 1 and reports frame offsets, declared and total sizes, compression state, classified errors, retained-byte peak, and incomplete tail boundaries.
