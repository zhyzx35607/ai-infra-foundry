# gRPC Framing Auditor

Reads JSONL HTTP/2 DATA capture records and audits gRPC's five-byte message envelope. It never decompresses or stores payload bytes: parsing retains at most a partial five-byte header and tracks body progress by count. Each record contains `stream_id` and optional `data` (byte array or hex string); `{ "stream_id": "id", "end": true }` closes a stream and emits its summary. Open streams are summarized at EOF. Since a gRPC envelope does not contain the decompressed length, callers may provide capture-side `uncompressed_sizes` metadata, for example `[{"message_index":0,"uncompressed_length":4096}]`; the auditor uses it to compare uncompressed size with declared compressed payload length.

```sh
cargo run --manifest-path projects/grpc-framing-auditor/Cargo.toml -- 16777216 1073741824 100 < capture.jsonl
```

The optional positional limits are maximum declared message bytes, maximum cumulative bytes per stream, and maximum wire-to-declared ratio for compressed envelopes. JSONL output is one deterministic summary per stream closure/EOF, including stable diagnostic categories and byte offsets.
