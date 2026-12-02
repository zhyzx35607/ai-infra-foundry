# Bounded eBPF Abstract-Interpretation Verifier

An offline verifier for a deliberately small, documented subset of eBPF. Input is a raw byte stream of 8-byte eBPF instructions. The CLI reports a deterministic JSON proof summary and exits 0 for accepted programs, 1 for rejected programs, and 2 for input/usage errors.

## Supported bytecode

The decoder supports `MOV64_IMM`, `ADD64_IMM`, `SUB64_IMM`, `LDXDW` from `r10` stack, `STXDW` to `r10` stack, unconditional `JA`, signed immediate conditional `JEQ/JNE/JGT/JGE/JLT/JLE/JSGT/JSGE/JSLT/JSLE`, and `EXIT`. Registers are `r0`–`r10`; `r10` is the read-only frame pointer. Stack size is exactly 512 bytes. All other opcodes, nonzero instruction padding, invalid register nibbles, and non-stack memory operations are rejected.

Conditional jumps compare the destination register against the signed 32-bit immediate. Jump offsets are relative to the next instruction. Every target must be in range. The CFG must be reachable from instruction 0 and every reachable path must terminate at EXIT. Cycles are accepted only if they are a canonical decrementing bounded loop: a conditional `JGT/JGE/JNE` against an immediate with a finite known counter range, its taken edge goes backward to the loop header, and the loop body has exactly one decrement of that counter before the branch. The verifier accounts for at most 1,000,000 iterations. Other cycles are rejected.

Register values use signed 64-bit intervals. Joins widen by interval hull; arithmetic overflow becomes unknown. Loads/stores require an exact stack offset based on r10, 8-byte alignment, and a fully in-bounds 8-byte access. Stack slots retain intervals; uninitialized loads are rejected. This is a teaching verifier for the documented subset, not a kernel verifier or a general eBPF security boundary.

## Usage

```sh
cargo run --offline -- fixtures/bounded-loop.bin
cargo run --offline -- --json fixtures/bounded-loop.bin
```

A fixture may also be provided as whitespace-separated hex using `--hex`; malformed bytecode has a stable instruction index and reason in the report.
