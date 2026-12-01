# Paged KV-cache allocator

A standalone Rust block allocator and deterministic trace simulator for inference KV sequences. Capacity is measured in fixed-size token blocks. Shared prefixes increase block reference counts, and appending to a partially filled shared tail triggers copy-on-write.

## Trace format

Each JSONL line contains one operation: `{"op":"start","id":"request"}`, `{"op":"grow","id":"request","tokens":12}`, `{"op":"share","source":"request","id":"branch","prefix_tokens":16}`, or `{"op":"release","id":"request"}`. Prefix sharing can end on a partial block only when it shares the complete source sequence. Failed growth leaves the sequence unchanged.

## Commands

Run a bounded simulation and emit JSON metrics:

```sh
cargo run --manifest-path Cargo.toml --locked -- run benchmark.jsonl --capacity-blocks 12 --block-tokens 8
```

Compare paged allocation to contiguous per-sequence reservation on the reproducible synthetic benchmark:

```sh
cargo run --manifest-path Cargo.toml --locked -- benchmark benchmark.jsonl --block-tokens 8
```

Metrics include live allocated and reserved tokens, internal waste, peak occupied blocks, admission failures, successful growths, and block reuse accounting.
