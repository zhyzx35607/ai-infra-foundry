# Kernel Roofline

A standalone Rust analyzer for declarative tensor workloads. It estimates an ideal roofline lower bound from declared FLOPs, full-tensor reads and writes, machine peak rates, and per-operation launch overhead. Results are deterministic JSON objects emitted one per input JSONL record.

## Run

```sh
cargo run --manifest-path projects/kernel-roofline/Cargo.toml < projects/kernel-roofline/fixtures/synthetic.jsonl
```

Each input line contains a `workload`, an array of `profiles`, and optionally `fusion_limits`. Tensor dimensions are positive integers. Supported dtypes are `f16`, `bf16`, `f32`, `f64`, `i8`, and `i32`. Every operation declares a nonempty `reads` and `writes` array of tensor names, and an exact `flops` count. Set `intermediate` to a written tensor and `fusion_group` to opt operations into a fusion candidate.

A workload example:

```json
{"workload":{"name":"pointwise","tensors":[{"name":"input","shape":[1024],"dtype":"f32","external":true},{"name":"tmp","shape":[1024],"dtype":"f32"},{"name":"output","shape":[1024],"dtype":"f32","external":true}],"operations":[{"name":"scale","flops":1024,"reads":["input"],"writes":["tmp"],"intermediate":"tmp","fusion_group":"pointwise"},{"name":"bias","flops":1024,"reads":["tmp"],"writes":["output"],"fusion_group":"pointwise"}]},"profiles":[{"name":"gpu","peak_flops_per_second":1e12,"memory_bytes_per_second":1e11,"launch_overhead_seconds":0.000005,"max_shared_memory_bytes":49152,"max_registers_per_thread":128,"max_threads":1024}]}
```

The estimate reports compute, bandwidth, and launch bounds in seconds, arithmetic intensity in FLOPs/byte, the maximum bound as predicted time, and assumptions. Fusion candidates preserve named intermediates consumed within the group only when they are not external or read by operations outside the group. Avoided traffic counts one write and one subsequent read. Candidates are ranked by the estimated saved launch and bandwidth time. Default fusion limits are four operations, 48 KiB shared memory, 128 registers per thread, and 1024 threads.

The model intentionally treats each declared read/write as a full tensor transfer and does not model cache reuse, occupancy, overlap, synchronization, or device-specific kernel efficiency. Supply measured sustained rates for the machine profile when available.
