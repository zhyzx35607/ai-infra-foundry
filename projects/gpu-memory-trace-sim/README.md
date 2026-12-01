# GPU memory trace simulator

A deterministic offline simulator for GPU tensor allocations. Trace JSON uses `version: 1` and ordered `allocate`/`release` events. Allocation IDs must be unique while live; sizes are positive and alignment must be a positive power of two. Releases must target live IDs. Invalid traces report their event index and reason. Failed capacity/fragmentation allocations are recorded and replay continues.

```sh
cargo run --manifest-path projects/gpu-memory-trace-sim/Cargo.toml -- replay projects/gpu-memory-trace-sim/traces/sample.json --strategy best-fit --capacity 4096
cargo run --manifest-path projects/gpu-memory-trace-sim/Cargo.toml -- generate /tmp/trace.json --seed 42 --count 500 --min-size 1024 --max-size 65536 --max-lifetime 12
```

Strategies are `first-fit`, `best-fit`, and `fixed-block` (rounds reservations to `--block-size`). Reports are versioned JSON with per-event allocated, reserved and fragmented bytes, reuse, peaks, and failures. Generation uses a fixed xorshift seed and deterministic lifetime/size draws.
