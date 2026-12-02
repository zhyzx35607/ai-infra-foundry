# Rust Native ABI Auditor

The auditor reads ELF files directly and accepts a platform-independent JSON inventory for other formats or toolchains. It does not load or execute inspected binaries. ELF inputs are capped at 256 MiB, section tables at 65,536 entries, and dynamic symbol tables at 1,000,000 entries.

ELF export inventory includes defined global, weak, and GNU-unique dynamic symbols with default or protected visibility. ELF does not generally encode Rust-level calling conventions in its dynamic symbol table, so that field is unavailable for ELF records. JSON inventories can retain calling-convention and version metadata from platform-specific extractors.

```sh
cargo run --offline --manifest-path projects/rust-abi-auditor/Cargo.toml -- capture libexample.so baseline.json
cargo run --offline --manifest-path projects/rust-abi-auditor/Cargo.toml -- compare baseline.json libexample-new.so
```

Capture writes a normalized JSON inventory. Compare emits JSON with added, removed, and changed symbols, severity, and evidence. Exit status is 0 for compatible changes, 1 for breaking changes, and 2 for input or command errors.

The portable JSON inventory format is an object with `format`, optional `architecture`, and `exports`. Each export has `name`, `visibility`, and optional `binding`, `symbol_type`, `calling_convention`, `version`, and `size` fields.

Run the library and CLI tests with `cargo test --offline --manifest-path projects/rust-abi-auditor/Cargo.toml`.
