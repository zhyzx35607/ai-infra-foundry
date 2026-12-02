# WASM Instance Snapshot Core

This crate encodes deterministic state captured at an explicit safe point. A caller supplies a 32-byte module fingerprint and must ensure execution is stopped while reading or replacing state. The crate does not integrate with a particular Wasm engine.

## Supported subset

- One linear memory with a page-aligned current size and declared maximum.
- Numeric globals of i32, i64, f32, and f64 types, preserved as exact bit patterns with mutability metadata.
- A funcref table represented by nullable function indices, plus its declared maximum.
- A fixed version 1 binary format with little-endian fields, explicit section lengths, compatibility fingerprint, and SHA-256 checksum.

Reference globals/tables, multiple memories or tables, externref, stacks, host resources, linker state, and execution counters are outside the format. Restore fully validates and allocates a replacement `InstanceState`; the caller performs the final atomic instance swap.

Default bounds are 64 MiB of current/maximum memory, 4,096 globals, 1,000,000 table entries, and the maximum corresponding encoded size. Callers can lower these through `Limits`. The checksum detects corruption and is not an authentication mechanism.

Run `cargo run --manifest-path projects/wasm-instance-snapshot/Cargo.toml -- roundtrip` for the built-in fixture round-trip and malformed-input checks.
