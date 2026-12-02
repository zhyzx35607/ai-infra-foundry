# Object Store GC Planner

Offline mark-and-sweep planning for a content-addressed object index. The manifest is JSON with `roots`, `snapshot_generation`, and `grace_generations`. The index is JSON Lines; each object has `id`, `bytes`, `generation`, and optional `references`.

Run `cargo run --offline -- MANIFEST.json OBJECTS.jsonl`. The JSON report sorts identifiers deterministically and includes reachable bytes, old unreachable reclaim candidates, protected objects, dangling edges, malformed records, and two identical advisory sweep phases. The planner never deletes objects. Any dangling reference or malformed record makes all unreachable objects protected because an incomplete graph cannot prove them safe. Otherwise, objects at or newer than `snapshot_generation - grace_generations` are protected from concurrent writers. Inputs are bounded to 4 MiB for the manifest, 16 MiB for the index, 64 KiB per record, 100,000 records, and 4,096 references per record.
