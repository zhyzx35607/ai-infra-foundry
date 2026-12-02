# Agent Protocol Fuzzer

A deterministic, model-based state-machine fuzzer for agent tool-call lifecycles. It models active, completed, and cancelled calls, configurable retries/cancellation/result behavior, and classifies invalid transitions. JSONL records contain the input trace, seed, violation, and a deterministically minimized trace.

## Use

```sh
cargo run -- run --seed 7 --cases 1 --steps 20
cargo run -- run --seed 7 --cases 1 --steps 0 --mutate duplicate_completion
cargo run -- run --seed 7 --cases 1 --steps 0 --mutate orphan_result
cargo run -- run --seed 7 --cases 1 --steps 0 --mutate cancel_after_completion
cargo run -- replay --input traces.jsonl
```

`--mutate` accepts `duplicate_completion`, `orphan_result`, or `cancel_after_completion`. Without mutation, generation accepts only transitions legal under the default rules. Rules are typed and can be supplied to the library generator/model; CLI defaults are conservative (`retry` and active cancellation enabled, results after cancellation disabled, eight calls).
