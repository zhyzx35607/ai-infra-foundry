# ELF Relocation Auditor

A bounded, non-executing ELF32/ELF64 reader. It inspects file metadata directly; it never maps or loads a target. JSON output includes section and symbol records, relocation records with symbol-resolution status and severity, and stable diagnostic codes. The summary provides counts by type and severity.

Supported relocation names currently cover i386 types 1, 2, 6, and 7; x86-64 types 1, 2, 4, 6, 7, and 8; and AArch64 types 257, 258, 260, 1025, and 1026. Other relocation types are reported as `unsupported_relocation`.

```sh
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml -- file.o
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml -- file.o --pretty
cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml -- file.o --max-file-size 67108864 --max-records 2000000
```

The CLI defaults to a 64 MiB input limit and 2,000,000 records per symbol or relocation table. `--max-file-size BYTES` bounds bytes read (the reader consumes at most limit + 1 to detect overflow); `--max-records COUNT` bounds table work and report allocations. The section table is capped at 65,536 entries. Parsing uses checked file ranges and never loads or executes the target. Exit status is 1 when parsing diagnostics are present and 2 for command, I/O, or file-limit errors.

The report checks linked symbol/string tables, symbol section indices, relocation symbol/target links, unresolved references, duplicate named definitions, and unsupported relocation kinds. Undefined symbols, including weak undefined symbols, remain unresolved. A defined weak binding is marked with warning severity. Relocation names cover i386 types 1, 2, 6, and 7; x86-64 types 1, 2, 4, 6, 7, and 8; and AArch64 types 257, 258, 260, 1025, and 1026. A relocation whose ELF machine has no matching decoder is labeled `unknown` and reported as `unsupported_relocation`.

`fixtures/` contains a valid empty ELF64 object, an object with an unresolved symbol, and malformed/truncated ELF examples. Regenerate them with `cargo run --manifest-path projects/elf-relocation-auditor/Cargo.toml --bin fixture-gen -- fixtures`.
