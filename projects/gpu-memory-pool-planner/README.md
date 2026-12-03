# GPU Memory-Pool Planner

Deterministic offline replay for GPU-style allocate, free, and resize traces. It models one contiguous pool with configurable capacity and power-of-two alignment. `best_fit` reserves the aligned request size and chooses the smallest fitting free range. `size_class` rounds each request to the smallest configured class and uses the same deterministic best-fit range selection. Freed adjacent ranges coalesce. Optional stream tags are retained in the trace input and do not change allocator decisions.

Trace JSON uses an `events` array. Allocation IDs must be unique while live, sizes are positive and at most 1 TiB, and stream tags are optional strings up to 256 bytes. Invalid frees and duplicate live IDs are retained as diagnostics. The parser limits input to 64 MiB and one million events.

```json
{"events":[{"op":"allocate","id":1,"size":24,"stream":"decode"},{"op":"resize","id":1,"size":40},{"op":"free","id":1}]}
```

Run both policies on a captured or synthetic trace, with defaults or explicit pool config. The CLI always compares `best_fit` and `size_class`:

```sh
cargo run --offline -- examples/fragmentation.json examples/fragmentation-config.json
cargo run --offline -- --synthetic 42 10000 2048 1048576
```

The bundled synthetic workload has a 32-byte pool, four 8-byte requests, two frees, and a final 16-byte request. `best_fit` fails at zero-based event index 6 because the two free 8-byte ranges are separated. `size_class` rounds each 8-byte request to 16 bytes, fails at event indexes 2 and 3, and reports 16 bytes of internal fragmentation at peak live memory. The JSON report includes peak reserved and live bytes, requested live bytes and internal/external fragmentation at the first event reaching peak live bytes, maximum internal/external fragmentation observed over the replay, reuse rate, failed allocation count and zero-based event indexes, and validation diagnostics. A failed growth resize keeps the existing allocation live and reports the failure. External fragmentation is free capacity outside the largest single free range. The seeded generator is deterministic for identical arguments.

The behavioral test runs this workload twice and checks byte-for-byte stable JSON, both policies' metrics, and their expected allocation failures.

Verify offline with `cargo test --offline` and strict Clippy with `cargo clippy --offline --all-targets -- -D warnings`.
