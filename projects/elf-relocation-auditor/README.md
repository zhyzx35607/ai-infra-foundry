# ELF Relocation Auditor

A bounded, non-executing ELF32/ELF64 reader. It inspects file metadata directly; it never maps or loads a target. JSON output includes section and symbol records, relocations, and stable diagnostic codes.

Supported relocation names currently cover i386 types 1, 2, 6, and 7; x86-64 types 1, 2, 4, 6, 7, and 8; and AArch64 types 257, 258, 260, 1025, and 1026. Other relocation types are reported as `unsupported_relocation`.

```sh
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml -- file.o
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml -- file.o --pretty
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml --bin fixture-gen -- /tmp/elf-fixtures
```

The parser caps section, symbol, and relocation counts and uses checked file ranges before reading tables. Exit status is 1 when parsing diagnostics are present and 2 for command or I/O errors.
