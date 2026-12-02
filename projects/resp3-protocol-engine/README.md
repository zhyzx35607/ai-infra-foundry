# RESP3 Protocol Engine

A bounded incremental RESP3 decoder and offline session auditor. The library exposes `Decoder`, configurable `Limits`, `Value`, and `SessionAuditor`.

The `resp3-audit` executable reads one JSON object per line from stdin. Each record has `encoding` set to `hex` or `base64`, a `data` string, optional `direction` set to `request` or `reply`, and optional `end` set to `true` to finish the stream and report unmatched exchanges.

```json
{"encoding":"hex","data":"2a310d0a2b50494e470d0a","direction":"request"}
{"encoding":"hex","data":"2b504f4e470d0a","direction":"reply","end":true}
```

Run with `cargo run --manifest-path projects/resp3-protocol-engine/Cargo.toml --bin resp3-audit`.
