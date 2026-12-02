# Bounded eBPF Abstract-Interpretation Verifier

This standalone verifier checks a documented eBPF instruction subset without a kernel. It accepts a JSON array of instruction objects, constructs and validates control flow, then analyzes register intervals, stack initialization, and reachable paths. Rejections carry a stable instruction index when the fault belongs to a decoded instruction.

## JSON input

```json
[
  {"op":"mov","dst":1,"imm":7},
  {"op":"store","src":1,"off":-8},
  {"op":"load","dst":2,"off":-8},
  {"op":"exit"}
]
```

Supported forms are `mov`, `add`, and `sub` with `dst` and signed 32-bit `imm`; `load` with `dst` and signed 16-bit `off`; `store` with `src` and `off`; `ja` with `off`; `branch` with `cond`, `dst`, `imm`, and `off`; and `exit`. Branch conditions are `eq`, `ne`, `gt`, `ge`, `lt`, `le`, `sgt`, `sge`, `slt`, and `sle`. Jump offsets are relative to the next instruction. Operands are range-checked and unknown operations are rejected.

The decoder implements `MOV64_IMM`, `ADD64_IMM`, `SUB64_IMM`, 8-byte `LDXDW` and `STXDW` through `r10`, `JA`, signed-immediate conditional jumps, and `EXIT`. Other opcodes and malformed encodings are unsupported. `r10` is read-only. Stack accesses must be aligned, 8-byte accesses within `[-512, 0)`, and loads require a previously initialized slot on every incoming path.

Registers begin uninitialized except for the read-only frame pointer `r10`. `mov` and stack loads initialize their destination. Arithmetic and conditional branches reject reads from uninitialized registers, and `EXIT` requires an initialized `r0` return value. Every exit path is checked independently through control-flow state joins.

All instructions must be reachable from instruction zero, all jump targets must be in range, and reachable paths must terminate. The supported bounded loop form has an initialized nonnegative counter and a backward branch that decrements that counter by one. The worklist is bounded by `--max-states`, which defaults to 1,000,000 states. This is a teaching verifier for this subset, not a kernel verifier or a general eBPF security boundary.

## CLI

```sh
cargo run --offline -- fixtures/program.json
cargo run --offline -- --max-states 100 fixtures/program.json
cargo run --offline -- --bytecode fixtures/bounded-loop.bin
```

The CLI emits one deterministic JSON report with a `diagnostics` array containing instruction-indexed evidence. `explored_states` counts worklist state visits. Exit codes are 0 for accepted programs, 1 for rejected programs, and 2 for file or argument errors.
