# Bounded eBPF Bytecode Analyzer

This offline analyzer parses a documented eBPF subset, validates control flow, propagates register intervals and initialized stack slots, and reports safety findings without loading code into the kernel.

The accepted subset is `MOV64_IMM`, `ADD64_IMM`, `SUB64_IMM`, 8-byte `LDXDW` and `STXDW` through `r10`, `JA`, signed-immediate conditional jumps, and `EXIT`. JSON input supports `mov`, `add`, `sub`, `load`, `store`, `ja`, `branch`, and `exit`. Jump offsets are relative to the next instruction. Stack accesses must be aligned, 8-byte accesses within `[-512, 0)`, and loads require initialization on every incoming path. The supported bounded loop form is a straight-line loop with one decrement of an initialized counter and a backward `gt 0` branch.

Input is limited to 8 MiB and analysis work is limited by `--max-states` (default 1,000,000). The CLI emits deterministic JSON. Unsafe programs exit with status 1, argument or file errors with status 2.

```sh
cargo run --offline -- fixtures/bounded-loop.bin --bytecode
cargo run --offline -- fixtures/out-of-bounds-stack.bin --bytecode
cargo run --offline -- fixtures/program.json
```
