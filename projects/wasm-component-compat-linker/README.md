# WASM Component Compatibility Linker

Offline, bounded interface checker for a documented JSON subset of WebAssembly component interfaces. It resolves each consumer import against an export with the exact same versioned identifier (`namespace:package/interface@MAJOR.MINOR`) and emits deterministic JSON diagnostics. Exit status is 0 for compatible, 1 for link incompatibility, and 2 for malformed input or invocation errors.

Manifests are limited to 1 MiB, 10,000 imports plus exports, and 64 nested type levels. Unknown JSON fields, duplicate same-direction interface identifiers, unknown primitives, unversioned identifiers, and excessive nesting are rejected. Function types contain ordered `params` and `results`. Types are primitive strings (`bool`, integer/float widths, `char`, `string`), or objects of the forms `{"record":{"field":TYPE}}`, `{"variant":{"case":TYPE_OR_NULL}}`, `{"list":TYPE}`, `{"option":TYPE}`, and `{"resource":{"name":"...","ownership":"own|borrow"}}`. Interfaces have `interface`, `function`, and optional string-array `capabilities`; manifests have `name`, `imports`, and `exports`.

The checker requires the provider's function parameter list to match the consumer's and checks each consumer record field exists with the same type; provider-added record fields are tolerated. Variant cases are checked in both directions and must match. Resource identity and ownership must match. Every consumer-declared capability must be offered by the provider. Exact interface IDs prevent implicit major/minor version negotiation; compatible evolution can be represented by a new interface ID with the same structural contract.

```sh
cargo test --manifest-path Cargo.toml --offline
cargo clippy --manifest-path Cargo.toml --all-targets --offline -- -D warnings
cargo run --offline -- fixtures/consumer.json fixtures/provider.json
```
