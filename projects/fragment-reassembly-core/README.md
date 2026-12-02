# fragment-reassembly-core

A protocol-agnostic bounded fragment assembler. Message IDs are opaque strings; callers provide fragment offset, declared message length, bytes, and monotonic time. `Config` bounds declared message size, concurrent incomplete assemblies, and total retained payload bytes. Concurrency pressure evicts the least recently updated assembly; `expire(now_ms)` and every `push` expire assemblies at the configured TTL.

Overlap handling is explicit: `RejectAny` rejects every overlap, `RejectConflicting` accepts identical duplicate bytes and rejects conflicting ones, and `FirstSeen` keeps existing bytes and fills only gaps. Completion requires every byte in the declared range. Statistics track retained payload bytes only (excluding allocator/index overhead); a completed message is returned to the caller and immediately removed from retained accounting.

Replay JSONL rows use `{ "id", "offset", "total_len", "data_hex", "now_ms" }`. The CLI emits diagnostics, completed payloads, and a bounded-memory stats snapshot after each input row.

```sh
cargo test --manifest-path projects/fragment-reassembly-core/Cargo.toml
cargo run --quiet --manifest-path projects/fragment-reassembly-core/Cargo.toml --bin fragment-replay -- projects/fragment-reassembly-core/fixtures/mixed.jsonl --max-message-bytes 64 --max-incomplete 4 --max-retained-bytes 16 --ttl-ms 10
```
