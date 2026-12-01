# Incremental Dataflow Core

A compact signed-differential engine for acyclic map, filter, group-count, and keyed-join graphs. Operators are declared in topological order. A `run` event supplies one JSONL workload containing ordered update steps. Each step is applied atomically, consolidated with checked signed arithmetic, and rejected if its emitted differential records exceed the configured buffer bound.

The Rust API exposes `Diff<K, V>` and `consolidate` for deterministic update consolidation. `Engine::full_recompute` provides a reference result for a named operator. Snapshots contain current arranged outputs. The `emitted` field counts consolidated differential records propagated through the graph.

Run the fixture with `cargo run --manifest-path projects/incremental-dataflow-core/Cargo.toml < projects/incremental-dataflow-core/fixtures/workload.jsonl`. Each non-empty line is either one operator declaration or one run event. Source declarations take the form `{"type":"source","name":"events","key":["id"],"batch":[]}`. Map, filter, group-count, and join events use their corresponding `type` and named input fields. Run steps contain source updates with signed row weights.
