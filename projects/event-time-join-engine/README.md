# Event-Time Join Engine

A standalone bounded two-stream keyed window join. Timestamps are unsigned integer event-time units; a `Window { before, after }` matches a left event at `t` with a right event in the inclusive interval `[t-before, t+after]`. Matching is by key and results are ordered by counterpart timestamp then id.

Each side has a monotonic watermark. An event is late when `event.timestamp + lateness < watermark` for its own side; the equality boundary remains accepted. A buffered event is finalized once the opposite watermark is strictly greater than its latest possible matching timestamp plus lateness. It is reported as `unmatched` if no counterpart remains buffered, otherwise as `evicted` after a match. Capacity bounds total retained events; an overflow event is rejected and reported explicitly.

Run tests and strict lint:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

Replay JSONL from stdin. Input rows are tagged `{"type":"event", ...}` or `{"type":"watermark","side":"left|right","timestamp":N}`. Events contain `side`, nonempty `key`, `timestamp`, nonempty `id`, and arbitrary JSON `value`.

```sh
cargo run -- --before 100 --after 100 --lateness 5 --capacity 10000 < trace.jsonl
```

Each output is a JSON object tagged with `type`; the final line reports `metrics` with retained-state and high-water counts. All ordering and diagnostics are deterministic for identical ordered input.
