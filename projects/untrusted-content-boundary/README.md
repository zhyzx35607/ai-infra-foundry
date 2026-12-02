# Untrusted Content Boundary

This crate stores trusted directives and untrusted content as explicitly typed, recursively nestable segments. The versioned JSON interchange representation preserves segment order, Unicode text, and nested quote or escape annotations.

Run the CLI with `cargo run --manifest-path projects/untrusted-content-boundary/Cargo.toml -- <annotate|inspect|validate> < messages.jsonl`. Input lines use `{"id":"...","text":"...","trust":"trusted|untrusted"}` for `annotate`. `inspect` and `validate` accept annotated output. Each command emits one JSON result per input line. The process returns 1 when scanner findings exist and 2 for malformed or oversized input.

The scanner reports heuristic instruction-like phrases only when they occur in untrusted segments. Byte offsets are measured in the concatenated depth-first segment text, making spans directly sliceable from that UTF-8 byte representation. Nested text contributes to the same stream immediately after its parent's text.

The default limits are 1 MiB per JSONL record and 32 nested segment levels. Library callers can select lower limits for decoding and encoding.
