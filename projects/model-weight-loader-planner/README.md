# Model weight loader planner

An offline planner for assigning model shards to accelerator memory and comparing sequential, bounded-parallel, and host-staged loading estimates. Input and output are deterministic JSON.

```sh
cargo run --manifest-path projects/model-weight-loader-planner/Cargo.toml -- projects/model-weight-loader-planner/fixtures/feasible.json
```

The command accepts a fixture path or reads JSON from stdin. Feasible plans exit 0, placement or policy capacity violations exit 2, and invalid input exits with an error. Shard bytes are the final accelerator allocation. Source bandwidth limits storage reads, `max_parallel_reads` bounds each source, `parallel_reads` bounds global parallel mode, and an optional source-to-device link supplies transfer bandwidth. Sequential mode performs one shard at a time. Parallel mode overlaps bounded source reads and transfers. Staged mode reports a transient host staging allocation for each shard before release at transfer completion.

Each policy reports transfer intervals, makespan, longest individual transfer estimate, device peak allocation with shard attribution, and bottleneck notes. Capacity placement sums final allocations per destination. The simulator assumes each source has independent read slots and each source-to-device link has a serialized transfer queue.
