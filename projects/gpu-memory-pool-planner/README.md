# GPU Memory-Pool Planner

Deterministic offline replay for GPU-style allocate, free, and resize traces. It models one contiguous pool with configurable capacity and power-of-two alignment. `best_fit` reserves the aligned request size and chooses the smallest fitting free range. `size_class` rounds each request to the smallest configured class and uses the same deterministic best-fit range selection. Freed adjacent ranges coalesce.

Trace JSON uses an `events` array. Allocation IDs must be unique while live, sizes are positive and at most 1 TiB, and stream tags are optional strings up to 256 bytes. Invalid frees and duplicate live IDs are retained as diagnostics. The parser limits input to 64 MiB and one million events.

```json
{"events":[{"op":"allocate","id":1,"size":24,"stream":"decode"},{"op":"resize","id":1,"size":40},{"op":"free","id":1}]}
```

Run both policies on a captured trace, with defaults or explicit config:

```sh
cargo run --offline -- examples/fragmentation.json examples/fragmentation-config.json
cargo run --offline -- --generate 42 10000 2048 1048576 > /tmp/gpu-trace.json
cargo run --offline -- /tmp/gpu-trace.json
```

The bundled 32-byte pool example has five 8-byte requests followed by two frees and a 16-byte request. `best_fit` fails only at event 6 because the free 8-byte ranges are separated. `size_class` rounds 8-byte requests to 16 bytes, failing at events 2 and 3 and reporting 16 bytes of internal fragmentation at peak live memory. The JSON report includes peak reserved and live bytes, live requested bytes and internal/external fragmentation at the live-byte peak, reuse rate, failed allocation count and event indexes, and validation diagnostics. Failed growth resize releases the prior block and reports the failure. External fragmentation is free capacity outside the largest single free range. The seeded generator is deterministic for identical arguments.

Verify offline with `cargo test --offline` and strict Clippy with `cargo clippy --offline --all-targets -- -D warnings`.
