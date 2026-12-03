# Paged KV Block Arena

This crate provides fixed-capacity CPU storage for per-token KV state. The arena allocates one `f32` slab at construction; each sequence holds a block table into that slab. Forks share tables by reference count, and append or overwrite performs copy-on-write when a target block is shared. A reservation checks the full required block count before publishing changes, so exhaustion leaves sequence contents and references intact.

The library exposes generation-tagged block handles, stale-handle validation, explicit `NoSpace` errors, exact block accounting, and an invariant checker. Its state width is configurable; a token is `state_width` contiguous `f32` values.

Run the deterministic oracle verifier and workload benchmark from this directory:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --release -- verify --seed 41 --operations 100000 --blocks 256
cargo run --release -- benchmark --seed 41 --operations 100000 --blocks 256
```

`verify` compares every live sequence with a dense token-state oracle after each deterministic and seeded operation, then releases all sequences and requires zero live blocks. `benchmark` executes the requested number of seeded append, overwrite, and truncate operations after exercising prefix sharing, branch divergence, forced exhaustion and recovery, and reclamation using larger token states. Both commands report copied COW payload bytes, live blocks before teardown, peak occupancy, and final occupancy. Timings depend on the host.

The crate has no third-party dependencies and declares its own Cargo workspace boundary.
