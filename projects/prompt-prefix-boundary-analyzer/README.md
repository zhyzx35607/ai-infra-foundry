# Prompt Prefix Boundary Analyzer

Analyzes JSONL pairs of tokenized candidate prompts and request prompts to identify exact reusable cache prefixes. Token IDs are flattened in segment order. Reuse is permitted only when the complete candidate token sequence matches the beginning of the request and tokenizer identity, model version, adapter, and execution settings all match. The analyzer never treats a shared partial token sequence as a reusable prefix; it reports when the common token count ends on an internal segment boundary as `boundary_hazard` for review.

Each input row has `id`, `candidate`, and `request`. Each prompt contains `tokenizer` (`name`, `revision`), `parameters` (`model_version`, nullable `adapter`, string-valued `execution_settings`), and ordered `segments` (`label`, integer `token_ids`). Unknown fields are rejected. Output is deterministic JSONL, one analysis object per trace, with reusable/common token counts, compatibility diagnostics, boundary hazard, and rejection reason.

Run `cargo run --manifest-path projects/prompt-prefix-boundary-analyzer/Cargo.toml -- projects/prompt-prefix-boundary-analyzer/fixtures/traces.jsonl`. Use `-` for stdin and `--max-records N` to bound input. Input records are limited to 1 MiB.
