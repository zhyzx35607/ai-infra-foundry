# lora-composition-planner

Offline Rust CLI for validating versioned LoRA metadata, diagnosing pair compatibility, and producing deterministic merge plans and checked parameter/memory estimates. Estimates use rank × (input + output) for low-rank parameters and summed rank × dimensions for the composed representation; they do not inspect model weights.

```sh
cargo test --manifest-path projects/lora-composition-planner/Cargo.toml
cargo clippy --manifest-path projects/lora-composition-planner/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/lora-composition-planner/Cargo.toml -- analyze projects/lora-composition-planner/fixtures/adapter-a.json projects/lora-composition-planner/fixtures/adapter-b.json
cargo run --quiet --manifest-path projects/lora-composition-planner/Cargo.toml -- plan projects/lora-composition-planner/fixtures/adapter-a.json projects/lora-composition-planner/fixtures/adapter-b.json
```
