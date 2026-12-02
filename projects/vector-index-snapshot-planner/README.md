# Vector Index Snapshot Planner

A deterministic JSON planner for immutable vector-index base snapshots and bounded update batches. It estimates retained-generation memory, delta storage, compaction read/write work, query segment fan-out, and tombstone stale-entry filtering. The planner reports periodic, size-triggered, and query-amplification-triggered scenarios and recommends the configured policy when that scenario fits the hard memory cap.

Run with `cargo run --manifest-path projects/vector-index-snapshot-planner/Cargo.toml --offline -- projects/vector-index-snapshot-planner/fixtures/sweep.json` or pipe one JSON workload to stdin. Output is compact JSON on stdout; invalid or over-limit input exits nonzero with an explanatory stderr message.

Input fields: `base_vectors`, `vector_bytes`, `query_rate_per_second`, `queries_per_second_per_segment`, ordered `update_batches` (`at_seconds`, `upserts`, `tombstones`), `policy` (`{"kind":"periodic","interval_seconds":60}`, `{"kind":"size_triggered","max_delta_vectors":1000}`, or `{"kind":"query_amplification_triggered","max_amplification":3.0}`), `memory_cap_bytes`, and `retained_generations`. Inputs are bounded to 1 MiB, 10,000 batches, 1 billion vectors per count, vector widths up to 1 MiB, and 100 retained generations.

Estimates are planning bounds: every upsert/tombstone is charged one vector width, retained generations are charged for the final live-vector upper bound, and merging charges a full base-plus-upsert vector scan/write. No index-specific graph/codebook overhead or measured hardware latency is assumed.
