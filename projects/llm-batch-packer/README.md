# Deadline-aware LLM inference batch packer

A deterministic Rust simulator compares three online policies for variable prompt and output lengths. Each request reserves prompt plus output tokens; a candidate batch is capacity checked using `max(request length) × sequence count`, which models padding. Partial batches wait up to the configured queue-delay bound. The single simulated server executes batches serially.

Input is bounded JSONL, one request per line:

```json
{"id":"r1","prompt_tokens":120,"output_tokens":40,"arrival_ms":0,"deadline_ms":250}
```

Run offline using a generated seeded trace with `cargo run --offline -- --seed 42 --count 100`, or pass `--input workload.jsonl` (use `-` for stdin). Output is one stable JSON comparison containing per-policy batches and per-request queue latency, completion, deadline miss, padding efficiency and batch utilization. Capacity and timing are configurable with `--max-tokens`, `--max-sequences`, `--max-queue-delay-ms`, `--service-ms-per-token`, and `--launch-overhead-ms`.

Validate with `cargo test --offline`, `cargo fmt --check`, and `cargo clippy --offline --all-targets -- -D warnings`.
