# Quantized Kernel Harness

A deterministic CPU harness for packed INT4 and INT8 matrix multiplication. INT4 values use signed two's-complement nibbles in low-nibble-first order; INT8 values use signed bytes. Scales are positive finite values, either one per tensor or one per input column/output channel. `row_stride` is measured in elements and padded packed tensors are supported.

Run `cargo test --manifest-path projects/quantized-kernel-harness/Cargo.toml`, then `cargo clippy --manifest-path projects/quantized-kernel-harness/Cargo.toml --all-targets -- -D warnings`. The CLI accepts an optional mode and scale, for example `cargo run --manifest-path projects/quantized-kernel-harness/Cargo.toml -- int4 0.125`; it emits one JSON document containing deterministic accuracy metrics and wall-clock timings. Timings vary by host and run; generated input values and numerical results are fixed.
