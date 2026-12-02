# Prompt Prefix Segmenter

A tokenizer-agnostic prompt template parser and workload analyzer. Templates use `{{name}}` for values and `{{#if flag}}...{{/if}}` for explicitly bounded optional regions. Variable values are appended verbatim and are never parsed as template syntax. Missing variables or condition flags are errors.

Fingerprints are SHA-256 hashes over length-delimited tokenizer identity, normalization policy, and normalized rendered segment bytes. Built-in policies are `identity`, `trim`, and `ascii_lowercase`; unknown policy names deliberately use identity behavior while remaining isolated by their policy name. This crate estimates reusable rendered segment prefixes; it does not simulate runtime token-cache behavior.

Inspect a single template:

```sh
cargo run --manifest-path projects/prompt-prefix-segmenter/Cargo.toml -- inspect 'System: {{role}}' --context '{"values":{"role":"assistant"}}' --tokenizer tokenizer-v1
```

Analyze a JSON workload with `prompts` entries containing `template`, optional `values`, and optional `conditions`:

```sh
cargo run --manifest-path projects/prompt-prefix-segmenter/Cargo.toml -- analyze workload.json
```
