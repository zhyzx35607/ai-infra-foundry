# cbor-inspector

A bounded, single-value CBOR decoder and deterministic-encoding auditor. Input is read from standard input. JSON output preserves CBOR integer/tag widths, value types, source byte spans, resource counters, and diagnostics.

```sh
printf '\xA1\x01\x02' | cargo run --quiet --manifest-path projects/cbor-inspector/Cargo.toml
printf '{"hex":"a10102"}\n' | cargo run --quiet --manifest-path projects/cbor-inspector/Cargo.toml -- --jsonl
```

Limits are configurable with `--max-bytes`, `--max-depth`, `--max-collection`, and `--max-items`. JSONL mode accepts one object per line with a hex string in `hex` and emits one result per input line.
