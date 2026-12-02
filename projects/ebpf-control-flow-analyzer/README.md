# Bounded eBPF Control-Flow Analyzer

Offline analyzer for a deliberately documented subset of eBPF instruction streams. It never loads code into the kernel. `cargo run -- fixtures/valid.txt` emits deterministic JSON; add `--binary` to consume raw 8-byte eBPF records.

Text records are one per line: `exit`, `ja OFFSET`, or `jeq|jne|jgt rN IMMEDIATE OFFSET`. Offsets are signed instruction-relative eBPF offsets from the instruction after the branch. The byte decoder accepts EXIT (0x95), JA (0x05), and immediate JEQ/JNE/JGT (0x15/0x55/0x25), with registers r0-r10. Other encodings are rejected. Input is limited to 65,536 instructions.

Conditional branches are modeled nondeterministically with both target and fallthrough edges. `bounded` means every reachable path in this CFG reaches EXIT and includes a maximum instruction count; reachable cycles without an exit are `non_terminating`; cycles with exits or malformed edges are `unknown`. This deliberately does not infer register values or prove loop bounds. Findings use zero-based source instruction indices.

Run `cargo test --all-targets` and `cargo clippy --all-targets -- -D warnings` from this directory.
