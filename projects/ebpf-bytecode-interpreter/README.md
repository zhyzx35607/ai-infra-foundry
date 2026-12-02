# Bounded eBPF Bytecode Abstract Interpreter

An ELF-independent analyzer for a bounded eBPF-like instruction stream. It models immediate/register moves and addition, stack loads and stores, unconditional and immediate-equality jumps, calls, and exits. Unsupported opcodes are reported as analysis limits. Register abstract values include scalar intervals, stack and context pointer offset intervals, uninitialized, and unknown values. Stack memory tracks initialization byte by byte. Control-flow states join by interval hull and initialized-byte intersection. A hard worklist budget terminates loops and is reported distinctly.

Run tests offline with `cargo test --manifest-path projects/ebpf-bytecode-interpreter/Cargo.toml --offline` and strict lint with `cargo clippy --manifest-path projects/ebpf-bytecode-interpreter/Cargo.toml --offline --all-targets -- -D warnings`.

The CLI accepts JSON with either `instructions` or raw `bytes`, plus optional `step_limit`, and emits stable compact JSON. Instruction objects use `op` values `mov_imm`, `mov_reg`, `add_imm`, `add_reg`, `load`, `store`, `jeq_imm`, `jump`, `call`, and `exit`. For memory instructions `imm` specifies width in bytes, with 1, 2, 4, and 8 accepted and other values conservatively treated as 8. Raw byte streams use little-endian 8-byte instruction slots and standard eBPF opcode bytes for the modeled operations.

The parser accepts at most 16,384 instructions. The analyzer caps worklist processing at 1,000,000 steps. Diagnostics have stable instruction byte offsets, severity, evidence, and uncertainty values. `definite` denotes a property established from the model, while `analysis_limit` denotes incomplete coverage. Context-memory bounds are runtime-dependent and are reported as possible findings.
