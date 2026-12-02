# Tool Call ABI

`tool-call-abi` compiles a versioned JSON tool contract into a canonical wire-schema representation, Rust/Python binding descriptors, and a SHA-256 ABI fingerprint. Contract version `1` (also accepted as `1.0`) supports object, array, string, integer, number, boolean, and null schemas; enum values; required and optional object members; and numeric, string-length, and array-length bounds. Unknown fields and schema keywords are rejected with machine-readable JSON diagnostics. Validation is bounded to 64 levels and 10,000 schema nodes.

```sh
cargo run --manifest-path projects/tool-call-abi/Cargo.toml -- compile contract.json
cargo run --manifest-path projects/tool-call-abi/Cargo.toml -- inspect contract.json
cargo run --manifest-path projects/tool-call-abi/Cargo.toml -- fingerprint contract.json
```

`compile` prints the normalized contract, generated source descriptors, and fingerprint as JSON. Descriptions do not affect the ABI hash, and tool and object member order does not affect canonical output.
