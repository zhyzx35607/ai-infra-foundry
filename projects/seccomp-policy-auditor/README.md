# seccomp-policy-auditor

Bounded analyzer for classic BPF seccomp filters. It parses instruction records, validates control flow and scratch-memory indices, reports unreachable instructions, and evaluates caller-supplied architecture, syscall number, and argument values. It never loads or executes a kernel filter.

Input is one JSON object on stdin with `instructions` containing `{ "code": u16, "jt": u8, "jf": u8, "k": u32 }` records and optional `evaluations` containing `{ "arch": u32, "syscall": u32, "args": [u64; 6] }` records. Output is compact deterministic JSON.

Supported instructions include common classic-BPF loads, ALU operations, jumps, scratch memory, and returns. Seccomp data absolute loads support syscall number at offset 0, architecture at offset 4, and six argument words starting at offset 16. Unsupported offsets are diagnosed during evaluation. Programs are limited to 4096 instructions.

Run `cargo test`, `cargo clippy -- -D warnings`, and `cargo run --quiet < policy.json` from this directory.
