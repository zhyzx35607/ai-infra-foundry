# wasm-memory-meter

A standalone Wasmtime runner for untrusted core WebAssembly modules. Each invocation uses a fresh engine and store, instruction fuel, a linear-memory cap, and an epoch deadline. The CLI emits one JSON execution record. Exit status is zero only for `completed`.

The selected export may have signature `() -> ()` or `() -> i32`. Modules can import only the three functions in module `meter`: `input_len() -> i32`, `read_input(pointer, capacity) -> i32`, and `write_output(pointer, length) -> i32`. Input and output are bounded byte buffers. Invalid pointers, insufficient input capacity, and output-limit violations are reported as `host_call_rejected`. All other imports are rejected before instantiation.

Run a module with:

```sh
cargo run --locked -- run fixtures/normal.wasm --export run --fuel 100000 --memory-bytes 65536 --timeout-ms 1000
```

Run the checked-in deterministic benchmark command with:

```sh
cargo run --locked --release -- bench fixtures/normal.wasm --export run --iterations 100 --fuel 100000
```

The benchmark reports wall-clock elapsed nanoseconds, aggregate consumed fuel, and mean fuel per invocation. Fuel is deterministic for a given binary and configuration. Wall time includes engine and module setup and is machine-dependent.

Fixtures include a normal completion, an infinite loop, a memory growth attempt, and a forbidden import. The memory fixture is constrained to one 64 KiB page to trigger the store memory limiter.
