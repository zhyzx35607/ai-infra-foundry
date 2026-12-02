# Linux perf counter multiplex analyzer

Offline analyzer for candidate perf-style event schedules. It checks group compatibility, counter capacity, and pinned-event constraints, then estimates phase-weighted scaled counts and per-event errors.

## Input format

The CLI accepts one JSON file path or `-` for standard input. The document has `counters`, `events`, `phases`, `schedules`, and `sampling` fields. Unknown fields are rejected. Input is limited to 1 MiB, 256 events, 128 counters, 128 phases, and 32 schedules.

Each counter has a unique `name`, hardware `group`, and positive integer `capacity`. Each event has a unique `name`, a compatible hardware `group`, a `pinned` boolean, and a non-negative baseline `rate`. Each phase has a positive `weight` and optional per-event `rates`. Phase weights are normalized by their sum. Events in one slot must belong to the same group, use counters from that group, and fit the sum of assigned counter capacities. A pinned event requires slot duty 1.0. A schedule must assign every event once.

Each schedule slot lists event and counter names and a `duty` in `(0,1]`. For each event and phase, the analyzer scales observed phase rate by inverse slot duty. It reports the weighted reference and scaled count, relative absolute error, and phase rate coefficient of variation. Sampling uncertainty is modeled as relative error divided by square root of `sampling.windows`. This is a transparent approximation and assumes independent sampling windows.

Run with `cargo run --offline --manifest-path projects/perf-counter-multiplex-analyzer/Cargo.toml -- projects/perf-counter-multiplex-analyzer/fixtures/schedules.json`.
