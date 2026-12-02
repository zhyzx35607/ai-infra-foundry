# WASM Fuel and Resource Budget Estimator

This offline Rust library and CLI inspect WebAssembly MVP binary modules and report decoded instruction counts, declared memory and table limits, and whether finite static bounds can be inferred.

## Run

From this directory, run `cargo run --offline -- <module.wasm>`. The CLI writes one JSON report to stdout. Invalid or unsupported modules produce a diagnostic on stderr and exit with status 1; usage and file errors exit with status 2.

## Estimates

The estimator assigns one fuel unit to each decoded opcode. This is a static instruction count, not a runtime cost model. A finite fuel upper bound is reported only when no function contains a loop; callers can supply loop bounds separately for workload-specific estimates. Memory peak is the declared minimum for defined, non-growing memories. It is unknown for imported memory or when a function uses `memory.grow`. Resource declarations include the sum of module memory/table minima and maxima when all maxima are declared.

The parser accepts MVP section and instruction forms needed for static analysis, limits input modules to 16 MiB, and rejects malformed encodings or unsupported opcodes rather than guessing their lengths. SIMD, threads, reference types beyond MVP table/value forms, and proposal extensions are unsupported.

## Validate

Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
