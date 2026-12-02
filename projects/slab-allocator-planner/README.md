# Slab Allocator Planner

Simulates allocation and free traces against configurable fixed size classes and page-sized slabs. The report includes per-class requested and allocated bytes, internal fragmentation, slab count, peak live-slot occupancy, retained bytes, reuse count, and mean reuse distance in trace events. Retained memory models slabs as resident after their slots become free.

## Trace format

Traces are JSON objects with an `events` array. Allocation IDs must be unique while live, sizes must be positive, and each free must reference a live allocation. Input is bounded to 64 MiB and one million events.

```json
{"events":[{"op":"alloc","id":1,"size":24},{"op":"free","id":1}]}
```

The simulator rejects requests larger than the largest configured class. Configuration uses strictly increasing classes no larger than `page_bytes`. The default page size is 4096 bytes, the default classes range from 8 through 4096 bytes, and the default reuse policy is LIFO. `fifo` is also supported.

## Usage

```sh
cargo run --offline -- trace.json
cargo run --offline -- trace.json config.json
cargo run --offline -- --generate 42 10000 2048 128 > trace.json
```

Synthetic traces use a fixed-seed xorshift generator. Allocation lifetimes are bounded by the requested lifetime, and generated traces are deterministic for identical arguments.

Run verification with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
