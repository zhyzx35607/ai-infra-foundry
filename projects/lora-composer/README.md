# LoRA Composer

A small, CPU-only library and CLI for validating adapter metadata and planning exact weighted LoRA compositions. Metadata schema version 1 records a base-model fingerprint and each target module's dimensions, rank, alpha, and scaling convention. Factors use `A[rank,input]` and `B[output,rank]`, representing `scale * B @ A`; scales are `alpha/rank`, `alpha/sqrt(rank)`, or direct `alpha` as explicitly declared.

Composition concatenates the source A matrices by rank and the weight-and-scale-adjusted B matrices. The result exactly represents the weighted sum and has rank equal to the sum of source ranks. Compatibility diagnostics distinguish errors from warnings for convention differences and rank expansion. Reconstruction error is relative Frobenius error against direct dense summation; a zero reference reports absolute Frobenius error.

Run the synthetic reference planner and its diagnostics with:

```sh
cargo run --manifest-path projects/lora-composer/Cargo.toml --locked
cargo run --manifest-path projects/lora-composer/Cargo.toml --locked -- --scenario base-mismatch
cargo run --manifest-path projects/lora-composer/Cargo.toml --locked -- --scenario rank-conflict
```

The versioned [JSON Schema](adapter-metadata.schema.json) defines the serialized metadata shape; the Rust types also validate semantic constraints at runtime. No model downloads or GPU are needed.
