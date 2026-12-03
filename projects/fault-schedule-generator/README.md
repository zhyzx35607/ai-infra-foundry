# Seeded distributed-system fault schedule generator

Generate deterministic, bounded schedules that simulators and integration harnesses can replay from the same JSONL artifact. A local SplitMix64 generator makes output byte-identical for the same configuration and program version. This tool produces schedules; it does not inject faults into a running system.

```sh
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- generate projects/fault-schedule-generator/fixture-config.json > projects/fault-schedule-generator/schedule.jsonl
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- validate projects/fault-schedule-generator/schedule.jsonl
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- summarize projects/fault-schedule-generator/schedule.jsonl
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- validate projects/fault-schedule-generator/fixture-invalid-schedule.jsonl
```

The last command exits with a validation error by design: the invalid fixture overlaps message loss and delay on the same link, and includes an out-of-horizon delay with a zero parameter. `validate` accepts optional `--max-events N` and `--max-duration T` bounds; omitted values default to 1,000,000 events and 10,000,000 ticks. Flags can lower or raise these values only up to the tool's hard ceilings. Generation checks the config's `max_events` and `max_duration` before returning a schedule.

## Configuration

The config declares a positive logical-time horizon (`duration`), upper bound (`max_duration`), and event-count bound (`max_events`). Generation rejects a horizon above `max_duration` and stops before exceeding `max_events`. At each tick, `event_rate` is the probability of starting an event group. `burst_probability` determines whether that group uses the configured `burst_distribution` or contains one event. A `uniform` distribution samples an inclusive `min..=max` group size (both at least two); a `geometric` distribution starts at two, is capped by `max`, and uses `continuation_probability` to decide whether to add another event. Every event occupies one tick and uses a half-open `[start, end)` interval.

`scope` selects the targets for message faults: `per_node` chooses a configured node, while `per_link` chooses a directed link between two different configured nodes. Process restarts always target a node. `fault_weights` select delay, loss, duplication, or restart events; weights must be finite, nonnegative, and have a positive total. Delay is at least one millisecond and is bounded by `max_delay_millis`. Duplicate events specify at least two copies. If a sampled same-tick event would conflict with an earlier event in its burst, the generator skips that candidate while retaining the remaining event order.

For a complete example, see [fixture-config.json](fixture-config.json).

## JSONL and validation

The first record is a schedule header containing the seed, full simulation horizon, and configured nodes, including trailing ticks without events. Every following record is a typed event with a target, fault, half-open interval, and explicit `order`. Consumers can replay records in `(start, order)` order; at a shared start time, lower `order` values run first. The header makes the target universe available to downstream validators. JSON field order and event order are stable.

Validation checks the header and node list, target endpoints, nonempty in-range intervals, fault parameters, event-count and simulated-duration limits, unique order values, and contradictory overlaps. Loss cannot overlap delay or duplication on the same target, and restart windows cannot overlap on one node; touching half-open intervals do not overlap. Other overlapping directives remain explicit ordered events for consumers to interpret. See [fixture-schedule.jsonl](fixture-schedule.jsonl) for an overlapping but valid example.
