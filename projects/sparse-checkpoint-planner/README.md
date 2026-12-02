# Sparse Checkpoint Planner

An offline Rust tool for comparing checkpoint layouts for sparse two-dimensional tensors. It validates COO and CSR inputs, estimates storage for coordinate and compressed-row encodings, and evaluates block packing and shard boundaries against a byte limit. Access-pattern reports separate metadata from value and index traffic and report read amplification.

The command line generates seeded synthetic sparsity cases and emits deterministic JSON so layout sweeps can be compared or checked into experiment records. Run the default sweep with:

```sh
cargo run --offline --manifest-path projects/sparse-checkpoint-planner/Cargo.toml -- --seed 7
```

Pass `--help` for supported dimensions, distributions, block sizes, shard limits, and output options.

## Model assumptions

All byte estimates use 4-byte values and indices. COO stores row and column indices per entry; CSR stores column indices per entry and one global row-pointer array. Blocks hold whole entries and include a fixed descriptor; shards include a fixed header and never exceed the configured byte limit. Read amplification compares block, shard, and CSR row-pointer bytes fetched by the selected access pattern to useful sparse value bytes requested; empty requests have zero amplification. These are deterministic layout estimates, not filesystem or device benchmarks.
