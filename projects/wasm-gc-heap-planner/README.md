# WASM GC Heap Pressure Planner

Replay bounded allocation traces to compare allocated volume, live-set peaks, collection triggers, reclaimed bytes, and estimated pause costs. Object IDs are deterministic and may be allocated only once per trace. `retain` validates that an object is live, while `release` removes its bytes from the current live set. A simulated collection reclaims the currently live set and clears it.

Events are one JSON object per line:

```jsonl
{"event":"phase","name":"startup"}
{"event":"allocate","id":"obj-1","size_bytes":256}
{"event":"retain","id":"obj-1"}
{"event":"release","id":"obj-1"}
```

Optional duration records set phase allocation rates:

```jsonl
{"phase":"startup","duration_ms":20}
```

Run `cargo run --manifest-path projects/wasm-gc-heap-planner/Cargo.toml --offline < trace.jsonl` for a replay. Use `--sweep` to evaluate the built-in threshold and heap-limit grid. The CLI emits JSON. The library exposes `replay`, `policy_sweep`, and `apply_phase_durations` for explicit policy configuration.
