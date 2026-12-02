# WASM Fuel Cost Planner

Static, bounded MVP subset planner. It parses a WebAssembly binary without executing it, applies profile opcode and host-import costs, and emits stable JSON. Loops are multiplied by the explicit `loop_iterations` policy value; this is a scenario estimate, not a proof of runtime bounds. Unknown opcodes are rejected because their immediates cannot be safely skipped; known but unpriced opcodes use `unknown_opcode_cost` and increment uncertainty.

Run `cargo run --offline -- <module.wasm> <profile.json>`. Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` to validate.
