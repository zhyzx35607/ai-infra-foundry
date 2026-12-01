# wasm-component-link-auditor

A bounded static auditor for WebAssembly component binaries. It reads component imports and exports, retains type-index references and adapter-section markers, and emits a deterministic JSON graph with unresolved-import, type-mismatch, and parse diagnostics.

```sh
cargo run --manifest-path projects/wasm-component-link-auditor/Cargo.toml -- provider.wasm consumer.wasm
cat component.wasm | cargo run --quiet --manifest-path projects/wasm-component-link-auditor/Cargo.toml
```

The CLI accepts `--max-bytes`, `--max-sections`, `--max-items`, and `--max-depth`. The parser rejects oversized input/section vectors, checked-length overflow, truncated sections, invalid names, and malformed external type encodings. Component binaries use the `\0asm\r\0\x01\0` version header. Current graph matching uses interface names and directly encoded external types; type-index signatures and nested component declarations are retained only as references or opaque adapter markers, so a result involving those encodings should be treated as an audit lead rather than a full canonical ABI proof.
