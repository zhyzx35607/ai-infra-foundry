# Event-Time Window Engine

A generic Go aggregation engine with event-time tumbling and sliding windows. Watermarks close windows, and allowed lateness determines when retained aggregates are evicted. Late records can be dropped, emitted as side output, or applied as corrections while the affected window remains retained.

The library accepts `Event[T]` values and a `Reducer[T, A]`. `Process` receives processing time independently from the event timestamp. `AdvanceWatermark` emits newly closed windows, `Snapshot` captures replay state, and `Restore` resumes from that state. State is bounded by `MaxWindowsPerKey` and returns `ErrStateLimit` if an input would exceed it.

Run the CLI from this directory with `go run ./cmd/window-engine`. It reads one JSON object per line from stdin. Event records use `type: "event"`, `key`, `event_time`, `processing_time`, and numeric `value`. Watermarks use `type: "watermark"` and `watermark`. A `type: "snapshot"` record emits the retained state. Each output line is JSON and final metrics report retained/peak windows and late/correction counts.

```sh
printf '%s\n' '{"type":"event","key":"api","event_time":8,"processing_time":100,"value":1}' '{"type":"watermark","watermark":10}' | go run ./cmd/window-engine -size 10 -slide 10 -allowed-lateness 5 -late-policy correction
```

Use `-records N -seed N` to generate a deterministic shuffled workload. Supported policies are `drop`, `side-output`, and `correction`.
