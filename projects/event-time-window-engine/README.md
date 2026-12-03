# Event-Time Window Engine

A generic Go aggregation engine with event-time tumbling and sliding windows. Processing time is supplied independently to `Process` and is recorded for telemetry; only event time chooses windows. Watermarks close a window when `watermark >= window.End`, and evict it when `watermark >= window.End + AllowedLateness`.

The library accepts `Event[T]` values and a `Reducer[T, A]`. `AdvanceWatermark` emits newly closed windows, `Snapshot` captures replay state, and `Restore` resumes from that state after validating its window geometry and per-key bound. State is bounded by `MaxWindowsPerKey`; an input that would exceed the bound returns `ErrStateLimit` without changing aggregate state. Configuration also ensures a single event cannot belong to more windows than this limit. Reducers may provide `Clone` for reference-backed aggregate values; the engine uses it to isolate snapshots and emitted results. Without `Clone`, aggregates should have value semantics.

An event is late if any window it belongs to has closed. Drop discards the whole event, and side-output returns the whole event without changing any aggregate, including overlapping windows that have not closed yet. Correction updates memberships whose windows have not expired, emits a revised result for each retained closed window, and still updates any overlapping open windows. Expired memberships are skipped; if every membership expired, the engine increments `uncorrectable_late_records`. Metrics count late input records once and expired memberships individually. A reducer should be associative and commutative when replay results must be independent of event order.

Run the CLI from this directory with `go run ./cmd/window-engine`. It reads one JSON object per line from stdin. Event records use `type: "event"`, `key`, `event_time`, `processing_time`, and numeric `value`. Watermarks use `type: "watermark"` and `watermark`. A `type: "snapshot"` record emits the retained state. Each output line is JSON and final metrics report retained/peak windows and late/correction counts.

```sh
printf '%s\n' '{"type":"event","key":"api","event_time":8,"processing_time":100,"value":1}' '{"type":"watermark","watermark":10}' | go run ./cmd/window-engine -size 10 -slide 10 -allowed-lateness 5 -late-policy correction
```

Use `-records N -seed N` to generate a deterministic shuffled workload. The generated replay advances watermarks during processing; `-watermark-every N` controls the event cadence and lets the workload exercise the selected late policy. Supported policies are `drop`, `side-output`, and `correction`.
