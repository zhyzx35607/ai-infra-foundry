# Streaming Top-K Sketch

This crate combines a Count-Min sketch with a bounded Space-Saving candidate table. Counter storage is `width * depth` 64-bit counters and the candidate table holds at most `capacity` strings. Updates accept positive integer weights. Merge requires identical width, depth, capacity, and seed and adds aligned counters, giving deterministic estimates independent of shard merge order.

For total stream weight `N`, Count-Min estimates never undercount and with probability at least `1 - delta` over the hash construction, any queried item has additive overestimate at most `epsilon * N`, where `width >= e / epsilon` and `depth >= ln(1 / delta)`. `Config::from_error` rounds these dimensions upward. The reported top-K lower bound is `max(0, estimate - ceil(epsilon * N))`. Candidate discovery is bounded by the Space-Saving table, so items omitted from the table cannot appear in a query. Merge preserves the Count-Min guarantee for the union stream. Candidate tables are combined deterministically from their union and the merged Count-Min estimates.

The JSONL CLI accepts one operation per line. Example operations:

```json
{"op":"create","id":"west","config":{"width":272,"depth":7,"capacity":128,"seed":42}}
{"op":"update","id":"west","item":"request-17","weight":12}
{"op":"query","id":"west","k":10}
{"op":"merge","into":"west","from":"east"}
{"op":"sweep","seed":42,"events":50000,"capacity":128}
```

Run `cargo test --manifest-path projects/streaming-topk-sketch/Cargo.toml` and `cargo clippy --manifest-path projects/streaming-topk-sketch/Cargo.toml --all-targets -- -D warnings`. The seeded sweep compares candidate estimates to exact counts across mixed uniform and Zipf-like identifiers for increasing sketch dimensions. It reports counter-cell counts alongside error results.
