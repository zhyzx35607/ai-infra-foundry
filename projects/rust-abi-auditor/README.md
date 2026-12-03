# Rust Native ABI Auditor

The auditor reads ELF files directly and accepts a platform-independent JSON inventory for other formats or toolchains. It does not load or execute inspected binaries. Inputs are capped at 256 MiB, ELF section tables at 65,536 entries, dynamic symbols at 1,000,000 entries, and JSON values at 8,000,000.

ELF export inventory includes defined global, weak, and GNU-unique dynamic symbols with default or protected visibility. GNU symbol versions are recorded with their default-version status. When section headers are absent, the auditor reads the dynamic and load segments and uses the SysV or GNU hash table to bound symbol inventory. ELF does not generally encode Rust-level calling conventions in its dynamic symbol table, so that field is unavailable for ELF records. JSON inventories can retain calling-convention and other platform metadata from platform-specific extractors.

```sh
cargo run --offline --manifest-path projects/rust-abi-auditor/Cargo.toml -- capture libexample.so baseline.json
cargo run --offline --manifest-path projects/rust-abi-auditor/Cargo.toml -- compare baseline.json libexample-new.so
```

Capture writes a normalized JSON inventory. Compare emits JSON with added, removed, and changed symbols, severity, and evidence. Exit status is 0 for compatible changes, 1 for breaking changes, and 2 for input or command errors.

The portable JSON inventory format is an object with `format`, optional `architecture`, and `exports`. Each export has `name`, `visibility`, and optional `binding`, `symbol_type`, `calling_convention`, `version`, `version_default`, and `size` fields. `version_default` is a boolean for versioned ELF exports and null when the input has no default-version metadata. Captured exports are sorted by name and version, and unspecified metadata is emitted explicitly as null. A null default-version status means unknown; it is compared only when both inventories provide a value.

Removed exports, architecture changes, calling-convention or symbol-type changes, symbol-version changes, binding changes, and data-symbol size changes are reported as breaking. Added exports are informational. Visibility changes and size changes without enough type metadata are warnings. Function size changes alone are ignored.

Check formatting, tests, and strict linting with:

```sh
cargo fmt --manifest-path projects/rust-abi-auditor/Cargo.toml -- --check
cargo test --locked --offline --manifest-path projects/rust-abi-auditor/Cargo.toml
cargo clippy --locked --offline --manifest-path projects/rust-abi-auditor/Cargo.toml --all-targets -- -D warnings
```
