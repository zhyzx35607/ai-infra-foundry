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

The decoder implements `MOV64_IMM`, `ADD64_IMM`, `SUB64_IMM`, 8-byte `LDXDW` and `STXDW` based on `r10`, `JA`, immediate conditional jumps, and `EXIT`. `gt/ge/lt/le` use unsigned 64-bit comparisons; `sgt/sge/slt/sle` use signed comparisons. Other opcodes, writes to `r10`, and malformed encodings are rejected. Stack accesses must be aligned 8-byte accesses within `[-512, 0)`. A load requires a previously initialized slot, and a store requires an initialized source register.

Registers begin uninitialized except for the read-only frame pointer `r10`. `mov` and stack loads initialize their destination. Arithmetic and conditional branches reject reads from uninitialized registers, and `EXIT` requires an initialized `r0` return value. The verifier explores each abstract register/stack state separately, retaining instruction-level evidence for the first unsafe state reached.

All instructions must be reachable from instruction zero and all jump targets must be in range. Backward control flow is accepted only for a straight-line loop whose counter is initialized to a positive constant immediately before its header, is decremented exactly once per iteration, and is tested by an unsigned `JGT counter, 0` latch. Other cycles are rejected. The loop bound is at most 1,000,000 iterations; the worklist and decoded instruction count are also bounded by `--max-states`, which defaults to 1,000,000. `explored_states` reports processed abstract states and `max_steps` reports the longest observed instruction path. This is a teaching verifier for this subset, not a kernel verifier or a general eBPF security boundary.

## CLI

```sh
cargo run --offline -- fixtures/program.json
cargo run --offline -- --max-states 100 fixtures/program.json
cargo run --offline -- --bytecode fixtures/bounded-loop.bin
```

The CLI emits one deterministic JSON report with a `diagnostics` array containing instruction-indexed evidence. `explored_states` counts worklist state visits. Exit codes are 0 for accepted programs, 1 for rejected programs, and 2 for file or argument errors.
