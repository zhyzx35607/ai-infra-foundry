# GPU memory planner

The planner estimates weight, activation, and KV-cache memory for a tensor-parallel group of heterogeneous accelerators. Inputs and output are JSON. Memory values in reports are bytes, and device capacity is specified in MiB.

Weights use the configured precision, with int4 rounded up to whole bytes. The weight tensor is divided into equal shards, rounding the last shard up. Activations use `batch_size × prompt_tokens × hidden_size × layers × activation_factor × precision_bytes` and are replicated on each device. KV memory is `2 × layers × kv_heads × head_dim × (prompt_tokens + generation_tokens) × precision_bytes` per sequence, multiplied by batch size and divided across devices. These formulas intentionally expose their assumptions rather than modeling framework-specific allocator overhead. `utilization` defines the fraction of physical device memory available to the workload.

Run a scenario from stdin or a JSON file:

```sh
cargo run --manifest-path projects/gpu-memory-planner/Cargo.toml -- --input projects/gpu-memory-planner/examples/feasible.json
```

Sweep batch size with a comma-separated list or inclusive `start:step:end` range:

```sh
cargo run --manifest-path projects/gpu-memory-planner/Cargo.toml -- --input projects/gpu-memory-planner/examples/feasible.json --sweep batch_size 1:1:8
```

Output has `schema_version: 1`, per-device accounting, KV sequence capacity, and a diagnostic for the device with greatest overflow. Sweeps preserve supplied value order for reproducible output.
