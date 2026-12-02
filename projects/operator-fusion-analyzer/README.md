# Transformer operator fusion analyzer

This crate validates a bounded version 1 graph IR and reports syntactic fusion candidates with explicit legality diagnostics. It does not estimate latency or claim speedups. Dimensions are positive integers or named symbols; tensors declare dtype, layout, and optional alias target. Operators declare typed kinds, dependencies, and side effects.

The analyzer recognizes linear/bias/activation, linear/normalization, normalization/activation, and attention-adjacent pairs. A pair is legal only when it is directly connected and the intermediate is not externally observable or aliased, consumers stay within the pair, neither operator has side effects, and the tensor metadata is consistent. Candidate and reason ordering is deterministic.

```sh
cargo test --manifest-path projects/operator-fusion-analyzer/Cargo.toml
cargo clippy --manifest-path projects/operator-fusion-analyzer/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/operator-fusion-analyzer/Cargo.toml -- --input projects/operator-fusion-analyzer/fixtures/valid.json
```

CLI input may also be read from stdin. Invalid IR exits with status 2 and a concise validation message on stderr.
