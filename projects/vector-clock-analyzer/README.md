# Vector clock analyzer

The library stores a vector clock as a membership epoch, sorted member IDs, and counters aligned to those IDs. `increment` checks member existence and counter overflow. `reconfigure` requires a strictly newer epoch, carries counters for retained members, initializes new members to zero, and discards retired members. Clocks from different epochs or with different member sets compare as `incomparable`.

The JSONL CLI accepts one event per line. Each event has a unique nonempty `id` and a `clock` object. Counters must align with the sorted `members` array.

```json
{"id":"write-a","clock":{"epoch":1,"members":["node-a","node-b"],"counters":[2,0]}}
```

Run with stdin or provide a file path. `--max-events`, `--max-members`, and `--max-pairs` bound analysis. The report includes every pair classification and `minimal_concurrent_pairs`, the deterministic list of event pairs classified as concurrent.

```text
cargo run --manifest-path projects/vector-clock-analyzer/Cargo.toml -- trace.jsonl
```
