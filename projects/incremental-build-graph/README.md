# Incremental Build-Graph Planner

The crate calculates stable action signatures for targets from their declared action, named input values, and dependency signatures. A target rebuilds when its computed signature differs from the supplied cache. Each rebuild includes a deterministic witness, and the plan includes the graph's estimated longest dependency path using per-target durations.

Manifests are bounded to 10,000 targets and 1,000 declared inputs per target. The CLI additionally limits input files to 16 MiB.

```sh
cargo run --offline --manifest-path projects/incremental-build-graph/Cargo.toml -- projects/incremental-build-graph/fixtures/before.json projects/incremental-build-graph/fixtures/cache.json
cargo run --offline --manifest-path projects/incremental-build-graph/Cargo.toml -- projects/incremental-build-graph/fixtures/after.json projects/incremental-build-graph/fixtures/cache.json
cargo test --offline --manifest-path projects/incremental-build-graph/Cargo.toml
cargo clippy --offline --manifest-path projects/incremental-build-graph/Cargo.toml --all-targets -- -D warnings
```

Manifest targets contain an `id`, optional `dependencies`, optional `inputs` map, an `action` string, and optional `duration_ms`. IDs use slash-separated ASCII alphanumeric, dot, underscore, or hyphen segments. Cache files have a `signatures` object and can be produced from the plan's `signatures` map. The cache fixture was seeded from `before.json`, so `after.json` rebuilds `lib` and its dependent `app` while keeping `docs` cached.
