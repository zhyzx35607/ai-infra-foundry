# eBPF Policy Auditor

An offline ELF64 little-endian eBPF object auditor. It reads ELF sections, symbol tables, relocation records, license metadata, and eBPF instructions without loading an object into the kernel.

```sh
cargo run --manifest-path projects/ebpf-policy-auditor/Cargo.toml -- object.o --policy policy.json
```

Policy keys include `allow_helpers`, `deny_helpers`, `allow_map_types`, `deny_map_types`, `allow_program_sections`, `deny_program_sections`, `allowed_licenses`, and `required_license`. Section policy strings are prefixes. The JSON report uses schema version 1 and stable ordering. A clean audit exits 0, policy violations exit 1, and input, policy, or parse errors exit 2.

The parser currently targets ELF64 little-endian eBPF objects and legacy 20-byte map definitions in `maps` or `.maps` sections. It bounds file input to 64 MiB and validates section, symbol, relocation, instruction, and control-flow bounds. Backward jumps are rejected because this static walk does not attempt loop interpretation.
