# Multipart Upload Planner

An offline Rust library and JSON CLI for checking provider multipart constraints, splitting an object into legal contiguous parts, and reducing upload event traces. No cloud SDK or credentials are needed.

`ProviderProfile` configures minimum and maximum part sizes, the part-count limit, object-size ceiling, and minimum final-part size. The planner selects the largest legal uniform target size needed to minimize part count, balances the final short part to satisfy its minimum, and clamps transfer parallelism to the requested concurrency and number of parts.

Run tests and lint checks offline:

```sh
cargo test --manifest-path projects/multipart-upload-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/multipart-upload-planner/Cargo.toml --all-targets --offline -- -D warnings
```

The CLI reads one JSON document from stdin. `mode` is `plan` or `trace`; each input supplies `profile`, `object_size_bytes`, and `concurrency`. Trace input also supplies ordered `events`, tagged by `kind`: `initiated`, `uploaded` with a one-based `part`, `retried` with a `part`, `completed`, or `aborted`. For example:

```json
{"mode":"trace","profile":{"min_part_size_bytes":5,"max_part_size_bytes":10,"max_parts":100,"max_object_size_bytes":1000},"object_size_bytes":24,"concurrency":3,"events":[{"kind":"initiated"},{"kind":"uploaded","part":1},{"kind":"retried","part":2},{"kind":"uploaded","part":2},{"kind":"completed"}]}
```

Output is deterministic JSON. Trace reports count requests, accepted uploaded parts, retries, configured transfer parallelism, recoverable bytes, idempotent duplicate events, and invalid transitions. Identical repeated events are idempotent; invalid state transitions are diagnosed rather than silently applied.

Fixtures cover minimum-size boundaries, interrupted and resumed uploads, duplicate events, and completion with missing parts. Invoke a fixture with `cargo run --quiet --manifest-path projects/multipart-upload-planner/Cargo.toml --offline < projects/multipart-upload-planner/fixtures/interrupted.json`.
