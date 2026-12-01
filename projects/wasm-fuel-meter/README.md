# wasm-fuel-meter

`wasm-fuel-meter` statically inspects WebAssembly core modules. It never instantiates or executes the input. Reports include a deterministic instruction-cost estimate, memory declarations, imports, start-function risk, and configured-budget findings.

```sh
cargo run --manifest-path projects/wasm-fuel-meter/Cargo.toml -- projects/wasm-fuel-meter/fixtures/normal.wasm
cargo run --manifest-path projects/wasm-fuel-meter/Cargo.toml -- projects/wasm-fuel-meter/fixtures/loop.wasm --fuel 100 --loop-multiplier 100 --human
```

JSON is the default output. Add `--human` for a readable report. Opcode costs can be set with repeated `--opcode-cost OPCODE=COST` options, where the opcode is decimal or hexadecimal, for example `--opcode-cost 0x10=15`. `--default-opcode-cost` sets the cost for unspecified opcodes.

Loop estimates multiply the function's instruction sum by `loop_multiplier` once for each syntactic loop, capped at eight loops per function. This is a conservative heuristic, not a runtime upper bound. The analyzer reports the assumption with the estimate. It does not expand direct or indirect call targets, and it flags call-bearing modules because repeated calls and recursion can exceed the estimate. SIMD and atomic instructions are rejected with an explicit diagnostic because this scanner does not decode their immediates. The CLI reads at most the configured module-size limit plus one byte. Names, vectors, imports, and function bodies also have parser bounds.

Fixtures contain small hand-encoded valid and malformed modules for deterministic estimates, import/start/memory findings, fuel limit enforcement, truncation, and oversized input behavior.
