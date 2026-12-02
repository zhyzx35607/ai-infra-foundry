# GPU Kernel Trace Attributor

Offline attribution of kernel traces against an explicit device capability profile. Inputs use SI units: FLOP/s, byte/s, byte counts, and microseconds. Kernel records require duration, operation and DRAM traffic counters, plus launch resource usage. Set a resource usage counter to zero only when unavailable, which adds an uncertainty flag. Unknown counter names are rejected through `unsupported_counters`.

Run `cargo run -- fixtures/mixed.json`. The analyzer reports arithmetic intensity in FLOP/byte, occupancy as a fraction, roofline time lower bounds in microseconds, a bottleneck category, and a deterministic ranked list. The bounded JSON input limit is 16 MiB and the trace limit is 100,000 kernels.
