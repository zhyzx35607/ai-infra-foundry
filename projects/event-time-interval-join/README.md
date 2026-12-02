# Event-Time Interval Join

A bounded, single-process streaming join for two event streams. The library API accepts typed events and key-extractor closures. For a left event at time `t`, a right event matches when its timestamp is in the inclusive range `[t - before, t + after]`. Duplicate timestamps and repeated keys are preserved. For a given arriving event, matches are returned in opposite-side event-time and insertion order.

Each side has an independent monotonic watermark. Advancing a side's watermark evicts buffered events on the opposite side that can no longer match future events from the advancing side. Left events are retained against the right watermark using the `after` horizon, while right events are retained against the left watermark using `before`. Each key and side is limited by `max_events_per_key`. Late means an event is behind the opposite watermark by more than the relevant inclusive match horizon.

Late policies are `drop`, `emit`, and `error`. The first two return explicit outcomes and update counters. `emit` reports the event as late to the caller without inserting it into join state. `error` returns an error and increments rejected-late metrics.

## JSONL CLI

`run` consumes one object per line. Event rows use `side`, `timestamp`, `key`, and optional `value`. Watermark rows use `side` and `watermark`. Output contains match and per-event outcomes followed by a report with counters and retained state.

```sh
cargo run --manifest-path projects/event-time-interval-join/Cargo.toml -- generate --seed 42 --events 100 --keys 8 > /tmp/workload.jsonl
cargo run --manifest-path projects/event-time-interval-join/Cargo.toml -- run --before 10 --after 10 < /tmp/workload.jsonl
```

The generator is deterministic for a given seed and produces bounded-size rows with periodic watermark advancement.
