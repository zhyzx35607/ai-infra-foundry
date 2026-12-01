# grammar-fuzzer

A standalone deterministic grammar-driven fuzzing crate. Grammar files are JSON objects with a `start` rule and named `rules`. Expressions use `terminal` (`value`), `sequence` (`items`), `alternative` (`choices`), bounded `repeat` (`item`, `min`, `max`), and `ref` (`name`). Recursive references are bounded by `--depth`; all output is bounded by `--max-bytes`.

The `run` command sends each generated input to a target executable on stdin. Nonzero exit status is a failure. Inputs that expose new output-position/byte signals are retained in the corpus; failures are minimized and stored with JSON metadata. `demo` exercises a small grammar internally and `bench` reports generation throughput, signal count, and corpus growth. A subprocess demo target is available as the `demo-target` binary and reports branch/length signals on stdout.

```sh
cargo run --manifest-path Cargo.toml -- demo --iterations 100 --seed 7 --out /tmp/grammar-demo
cargo run --manifest-path Cargo.toml -- bench --iterations 10000 --seed 7
cargo run --manifest-path Cargo.toml -- run --grammar fixtures/demo-grammar.json --target ./target/debug/demo-target
```

The subprocess protocol is stdin input, with stdout used for coverage signals and any nonzero exit treated as a crash/failure.
