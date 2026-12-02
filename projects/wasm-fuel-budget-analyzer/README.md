# WASM Fuel Budget Analyzer

Analyze a WebAssembly module against a JSON policy. The CLI prints a JSON decision with estimated fuel, memory and table limits, assumptions, uncertainty diagnostics, and per-limit comparisons.

```sh
cargo run -- module.wasm policy.json
```

Policy fields include `default_instruction_cost` and `instruction_costs`, which map opcode names such as `i32.numeric`, `load`, or `call` to fuel charges. `loop_bounds` maps `function-index:loop-ordinal` to a maximum iteration count, with zero-based loop ordinals within each function. An unannotated loop makes a finite fuel bound unavailable and causes the module to be treated as over budget. `default_import_fuel` and `import_fuel` assign conservative charges to each imported function declaration. `memory.grow` reserves the declared memory maximum, or the policy page cap when no maximum is declared.

The report includes `assumptions`, `uncertainty_diagnostics`, and `limit_comparisons` for fuel, memory pages, and table elements. Instruction costs use the configured default when an opcode has no override. Conditional control flow charges all parsed instructions, producing a conservative estimate.
