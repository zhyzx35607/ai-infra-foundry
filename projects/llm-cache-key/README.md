# llm-cache-key

Versioned request fingerprinting and cache-safety analysis for inference requests. Canonicalization v1 selects `prompt`, `messages`, `tools`, `parameters`/`generation`, and configured provider metadata (`model_revision`, `region`, `api_version`). Object key order and irrelevant top-level fields do not affect the key; array order, values, and selected metadata do. SHA-256 uses a library-specific domain prefix, a version field, and a length-prefixed canonical JSON document.

The default rules include provider metadata listed above and deliberately omit unrecognized provider fields. Configure omissions with repeated `--exclude /json/pointer`; exclusions are shown in the material and semantic exclusions trigger an unsafe diagnostic. Identity fields and stochastic/streaming generation settings also produce explicit safety reasons. Safety is policy guidance: a matching fingerprint alone does not establish that two tenants may share a result.

```sh
cargo test --locked
cargo clippy --locked -- -D warnings
cargo run --locked -- fixtures/equivalent-a.json fixtures/equivalent-b.json
cargo run --locked -- fixtures/equivalent-a.json fixtures/different.json
cargo run --locked -- fixtures/unsafe.json
```

The CLI emits JSON with both fingerprint materials, equality, and cacheability diagnostics. A single input emits its fingerprint and safety decision. Pass `-` to read a document from stdin.
