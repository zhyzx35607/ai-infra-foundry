# Linker Map Attributor

This crate parses bounded GNU ld and LLVM lld GNU-compatible map files into output sections, symbol and input-section contribution records, object-file attribution, and source-line diagnostics. It reports section bytes not covered by any parsed symbol or input-section contribution, counts duplicate symbol/address records, and separates discarded input-section bytes. Parsing and reporting are deterministic.

```sh
cargo run --manifest-path projects/linker-map-attributor/Cargo.toml -- projects/linker-map-attributor/fixtures/gnu.map
cargo run --manifest-path projects/linker-map-attributor/Cargo.toml -- projects/linker-map-attributor/fixtures/gnu.map --compare projects/linker-map-attributor/fixtures/lld.map --top 10 --pretty
```

Defaults bound input to 64 MiB and parsed records to 2,000,000; use `--max-file-size` and `--max-records` to lower or raise those caps. JSON is compact by default, `--pretty` formats it, and `--compare` emits stable positive symbol growth and per-section deltas. Unsupported non-empty lines in the linker map region produce `unrecognized_record` diagnostics with line numbers. The parser does not execute or inspect the linked binary.

Run tests and strict linting offline:

```sh
cargo test --manifest-path projects/linker-map-attributor/Cargo.toml --offline
cargo clippy --manifest-path projects/linker-map-attributor/Cargo.toml --offline --all-targets -- -D warnings
```
