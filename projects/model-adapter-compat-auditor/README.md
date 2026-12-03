# Model Adapter Compatibility Auditor

The auditor checks JSON metadata only. It never loads tensor weights, resolves model identifiers, or makes network requests. Its version 1 contract is in [manifest.schema.json](manifest.schema.json).

## Manifest contract

A manifest identifies a base model and an adapter, including optional fingerprints and adapter provenance. Tensor entries carry an exact name, positive dimensions, a role, and optional quantization metadata. LoRA factors use canonical names `<base-module>.lora_A` and `<base-module>.lora_B`. For matrix tensors, A has shape `[rank, input]`, B has shape `[output, rank]`, and the base module has shape `[output, input]`.

Both model and adapter declare whether their tensor inventories are complete. An absent tensor match is an incompatibility when the relevant inventory is complete. It remains an explicit unknown when that inventory is partial. Matching non-empty base-model identifiers and fingerprints establish model identity.

`supported_quantization` lists accepted, exact quantization configurations. Each quantized tensor must use one of them. `supported_quantization_combinations` lists accepted base-model and adapter quantization pairs. The A and B factors for a module must use the same configuration. Missing quantization metadata or either absent policy field is unknown rather than an implicit unquantized format or empty supported set.

Reports use `compatible`, `incompatible`, or `indeterminate` classification. Findings have stable codes, severity, exact tensor evidence, and remediation hints. Unknowns are sorted descriptions of checks that could not be established from the supplied metadata.

## Run

Run the CLI against a fixture or pass `-` to read a manifest from standard input.

```sh
cargo run --offline --manifest-path projects/model-adapter-compat-auditor/Cargo.toml -- projects/model-adapter-compat-auditor/fixtures/compatible.json
```

Verify the implementation with the focused unit tests and Clippy.

```sh
cargo test --manifest-path projects/model-adapter-compat-auditor/Cargo.toml --offline
cargo clippy --manifest-path projects/model-adapter-compat-auditor/Cargo.toml --all-targets -- -D warnings
```

Synthetic fixtures cover a compatible adapter, renamed target tensors, incompatible dimensions, and absent quantization metadata.
