# OpenTelemetry Metric Exemplar Trace Linker

Offline Rust CLI that correlates metric exemplars with spans using trace/span identity and timestamp windows. Output is deterministic JSON with `linked`, `ambiguous`, `dangling`, and `malformed` classifications and evidence for unresolved links.

## JSONL interchange

Each non-empty line is a JSON object with a `type` discriminator. A span record has `type: "span"`, `trace_id`, `span_id`, `start_time_unix_nano`, `end_time_unix_nano`, and optional `name`. An exemplar record has `type: "exemplar"`, `timestamp_unix_nano`, numeric `value`, `trace_id`, `span_id`, and optional `trace_flags`, `window_ns`, and `metric`. Flags are two hexadecimal digits. IDs are 32 hexadecimal digits for traces and 16 for spans. A `0x` prefix is accepted and IDs are normalized to lowercase. All-zero identifiers are invalid.

An exemplar matches a span when identity agrees and its timestamp falls from `start - window` through `end + window`, inclusive. `window_ns` overrides the command default. Without it, the default is one second. A unique candidate is linked, multiple candidates are ambiguous, and no in-window candidate is dangling. The report retains candidate identities and timestamp-window evidence. Ingestion is limited to 1 MiB per line and 200,000 records. Windows are capped at one day.

Run `cargo run --offline -- --input fixtures/cases.jsonl` or pipe JSONL on stdin. Use `--window-ns N` to set the default tolerance and `--output FILE` to save the same report printed on stdout. Verify with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
