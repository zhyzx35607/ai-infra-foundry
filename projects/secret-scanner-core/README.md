# Secret Scanner Core

A bounded-memory Rust scanner for credential-like tokens in byte streams. Rules match a literal prefix followed by a bounded candidate, then apply a Shannon-entropy threshold and optional literal suppressors. Match reports contain rule IDs and byte spans only.

Run with `cargo run --offline --manifest-path projects/secret-scanner-core/Cargo.toml -- [--rules rules.json] [--max-input-bytes N]`. Rules are a JSON array, for example:

```json
[{"id":"service-token","prefix":"tok_","min_len":16,"max_len":48,"min_entropy":3.0,"suppress":["example"]}]
```

The CLI reads one JSON object per input line. Provide rules inline or with `--rules`. Each request accepts `op` (`scan`, `redact`, or `count`), either `input` or a `chunks` array, optional `rules`, and optional `input_limit`. The effective input limit is capped by `--max-input-bytes`. Responses include `matches` and per-rule `counts`. Redaction responses also include `redacted`, with matched spans replaced by `[REDACTED]`.
