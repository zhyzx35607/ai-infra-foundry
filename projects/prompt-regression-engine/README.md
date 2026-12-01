# Prompt Regression Engine

An offline JSONL comparator for versioned prompt output cases. Each corpus line has an `id`, `expected`, `actual`, and `config` object. Configuration version 1 supports JSON Pointer `ignore_paths`, `required_paths`, per-path `numeric_tolerances`, and text modes `exact`, `normalized`, or `token_overlap` with a threshold from 0 through 1.

Run `cargo run --manifest-path projects/prompt-regression-engine/Cargo.toml -- projects/prompt-regression-engine/fixtures/regression.jsonl` to print one deterministic JSON report. Use `-` as the corpus path to read standard input and `--max-cases N` to set the corpus case limit. Input lines are limited to 1 MiB and unknown fields or unsupported configuration versions are rejected.

Token overlap uses Jaccard similarity over lowercase, whitespace-normalized token sets. Structural findings report JSON Pointer paths. Numeric tolerance boundaries account for floating-point representation error.
