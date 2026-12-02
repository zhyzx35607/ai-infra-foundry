# Bounded eBPF abstract interpreter

This tool reads raw little-endian eBPF instruction bytes (not ELF files) and
prints one deterministic JSON object. The decoder accepts the standard
8-byte instruction layout and `lddw` pairs, with a 65,536-slot bound. The
analyzer starts with `r1` as context and `r10` as the stack-frame pointer.

The analyzed subset includes immediate/register `mov`, immediate scalar
`add`/`sub`, selected scalar ALU operations, conditional/unconditional jumps,
loads, stores, `lddw`, and exit. Stack stores establish byte initialization;
stack loads require all accessed bytes to be initialized. Stack offsets and
scalar intervals join conservatively at control-flow merges. Context accesses,
unsupported opcodes, and exhausted worklists are reported as limitations.
Invalid jump destinations, scalar memory bases, out-of-frame stack accesses,
and uninitialized reads are violations. This is a static subset analyzer,
not a kernel verifier replacement.

```text
cargo run --offline -- <bytecode-file> [max-steps]
```

The JSON response has `analysis` and `error` fields. Analysis includes
`proven_safe`, `violations`, `limitations`, reachability, and a compatibility
`findings` array combining the latter two categories.
