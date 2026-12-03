# Model Adapter Compatibility Auditor

Version 1 manifests describe base-model tensor names and shapes, adapter LoRA tensor names and shapes, quantization parameters, declared target modules, and adapter provenance. The auditor uses metadata only. It does not open model weight files, resolve model identifiers, or make network requests.

Run `cargo run --offline --manifest-path projects/model-adapter-compat-auditor/Cargo.toml -- projects/model-adapter-compat-auditor/fixtures/compatible.json`. A manifest path can be replaced by `-` to read JSON from standard input. Output is one deterministic JSON report with `compatible`, `incompatible`, or `indeterminate` classification, sorted findings, exact tensor evidence, remediation hints, and explicit unknowns.

LoRA tensors use canonical names `<base-module>.lora_A` and `<base-module>.lora_B`. For matrices, A has shape `[rank, input]`, B has `[output, rank]`, and the base module has `[output, input]`. A quantization configuration must be present in `supported_quantization` to be accepted. Missing quantization metadata is reported as unknown.

Fixtures cover a compatible adapter, renamed module tensors, incompatible dimensions, and ambiguous quantization metadata. Verify with `cargo test --manifest-path projects/model-adapter-compat-auditor/Cargo.toml --offline` and `cargo clippy --manifest-path projects/model-adapter-compat-auditor/Cargo.toml --all-targets -- -D warnings`.
