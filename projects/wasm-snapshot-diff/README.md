# WebAssembly snapshot diff planner

`wasm-snapshot-diff` defines a bounded, runtime-neutral JSON snapshot for a
WebAssembly instance and computes validated restore plans between compatible
snapshots. It consumes captured data only: it does not parse, instantiate, or
execute Wasm modules.

Snapshots record a module SHA-256 fingerprint, memory limits and full 64 KiB
pages, mutable and immutable global values (including raw float bits), table
layouts and entries, active/passive data-segment state, and opaque host-owned
handles. JSON byte payloads are arrays of unsigned byte values. Validation
checks the format version, fingerprint form, page lengths and indexes, memory
limits, state ordering, references, and configured object-size bounds before
the planner uses a snapshot.

The diff planner rejects incompatible module fingerprints or state layouts.
For each changed memory page it chooses the lowest estimated cost among XOR,
zero-run, and literal encodings. The patch also records changed globals, table
entries, data-segment state, and handles. Applying a patch validates the base
snapshot and the reconstructed target before returning it; callers can then
install the new state at their runtime's safe point.

## CLI

All commands accept bounded JSON snapshots. Snapshot inputs can also use the
framed binary form described below. `--max-input-bytes` defaults to 64 MiB and
limits file reads before parsing.

```text
cargo run --manifest-path projects/wasm-snapshot-diff/Cargo.toml -- fixtures fixtures
cargo run --manifest-path projects/wasm-snapshot-diff/Cargo.toml -- inspect fixtures/before.json
cargo run --manifest-path projects/wasm-snapshot-diff/Cargo.toml -- diff fixtures/before.json fixtures/after.json --output projects/wasm-snapshot-diff/target/change.json
cargo run --manifest-path projects/wasm-snapshot-diff/Cargo.toml -- apply fixtures/before.json projects/wasm-snapshot-diff/target/change.json --output projects/wasm-snapshot-diff/target/restored.json
cargo run --manifest-path projects/wasm-snapshot-diff/Cargo.toml -- fixtures projects/wasm-snapshot-diff/target/wasm-snapshot-fixtures
```

`inspect` validates and reports the snapshot's module, memory, globals, tables,
segments, and handles. `diff` prints a canonical JSON patch or writes it to
`--output`. `apply` prints canonical JSON by default; pass `--binary` to write
the framed form. `fixtures` (also available as `generate`) writes compatible
before/after snapshots in JSON and binary, an incompatible-layout JSON
snapshot, a patch, and the expected restored JSON snapshot. The fixture command
verifies byte-for-byte snapshot equality after patch application before writing
outputs.

The deterministic binary container is intentionally simple:

```text
8 bytes  magic `WSDIFF01`
8 bytes  canonical JSON body length, unsigned little-endian
N bytes  canonical compact UTF-8 JSON snapshot
```

The decoder requires the declared body length to match the input exactly and
rejects truncation, trailing bytes, and bodies above the configured bound.

## Verification

```text
cargo test --manifest-path projects/wasm-snapshot-diff/Cargo.toml
cargo clippy --manifest-path projects/wasm-snapshot-diff/Cargo.toml --all-targets -- -D warnings
```
