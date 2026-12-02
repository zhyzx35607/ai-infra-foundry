# GPU collective simulator

This crate estimates deterministic communication completion times for ring and binary-tree all-reduce, all-gather, and reduce-scatter schedules. Times use microseconds and bandwidth uses bytes per microsecond. A nonempty contention group serializes transfers within each communication round. Links omitted from the topology are unsupported routes.

Run `cargo run --manifest-path projects/gpu-collective-sim/Cargo.toml -- --ranks 8 --bytes 1048576 --algorithm ring` for seeded synthetic topology output. Pass `--topology topology.json` to read a topology, or `--topology -` to read JSON from stdin. Add `--benchmark` to compare ring and tree at 1 KiB, 1 MiB, and 64 MiB.

Topology JSON has `ranks` with `id` and `placement`, and directed `links` with `from`, `to`, `latency_us`, `bandwidth_bytes_per_us`, and optional `contention_group`.
