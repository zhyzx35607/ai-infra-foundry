# Container Mount Namespace Exposure Planner

Reads one bounded JSON manifest from standard input and emits a deterministic JSON exposure report. Paths must be absolute; `.` and in-root `..` are normalized, while traversal above root, duplicate normalized targets, unknown fields, overlong paths, and more than 256 mounts are rejected.

```json
{
  "mounts": [
    {"source":"/srv/data","target":"/app/data","mode":"read_only","propagation":"private"},
    {"source":"/etc/ssh","target":"/secrets/ssh","mode":"read_write","propagation":"shared"}
  ]
}
```

`mode` defaults to `read_only` and accepts `read_only` or `read_write`. `propagation` defaults to `private` and accepts `private`, `slave`, `shared`, or `unbindable`. Declarations are applied in input order; later descendant mounts are recorded as shadowing mounts beneath earlier targets. Findings include declaration indices and normalized source/target evidence paths. Sensitive host prefixes include `/etc`, `/root`, `/home`, `/var/run`, `/run`, `/proc`, `/sys`, and `/dev`.

Run with `cargo run --offline --manifest-path projects/container-mount-planner/Cargo.toml < manifest.json`.
