# Multipart Upload Planner

An offline Rust library and JSON CLI for checking provider multipart constraints, splitting an object into legal contiguous parts, and reducing upload event traces. No cloud SDK or credentials are needed.

`ProviderProfile` configures minimum and maximum part sizes, the part-count limit, object-size ceiling, and minimum final-part size. The planner uses the fewest possible parts, fills earlier parts up to the provider maximum while reserving legal minimum sizes for the rest, and clamps transfer parallelism to the requested concurrency and number of parts. Profile validation returns stable, readable diagnostics.

Run tests and lint checks offline:

```sh
cargo test --manifest-path projects/multipart-upload-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/multipart-upload-planner/Cargo.toml --all-targets --offline -- -D warnings
```

The CLI reads one JSON document from stdin. `mode` is `plan` or `trace`; each input supplies `profile`, `object_size_bytes`, and `concurrency`. Trace input also supplies ordered `events`, tagged by `kind`: `initiated`, `uploaded` with a one-based `part`, `retried` with a `part`, `completed`, or `aborted`. For example:

```json
{"mode":"trace","profile":{"min_part_size_bytes":5,"max_part_size_bytes":10,"max_parts":100,"max_object_size_bytes":1000},"object_size_bytes":24,"concurrency":3,"events":[{"kind":"initiated"},{"kind":"uploaded","part":1},{"kind":"retried","part":2},{"kind":"uploaded","part":2},{"kind":"completed"}]}
```

Output is deterministic JSON. Trace reports count requests, accepted uploaded parts, retry attempts, transfer parallelism, reusable uploaded bytes, remaining transfer bytes, idempotent events, and invalid transitions. Repeated initiation and successful part uploads are idempotent while the upload is active. Each `retried` event represents a distinct retry request, so repeated retry events count separately. Duplicate terminal events are idempotent, while any other event after completion or abort is diagnosed. Aborting discards staged parts: reusable bytes become zero and the full object must be transferred again.

Fixtures cover the short-final-part minimum, interrupted work, duplicate part events, and completion with missing parts. Run all fixtures offline with:

```sh
for fixture in projects/multipart-upload-planner/fixtures/*.json; do
  cargo run --quiet --manifest-path projects/multipart-upload-planner/Cargo.toml --offline < "$fixture"
done
```
