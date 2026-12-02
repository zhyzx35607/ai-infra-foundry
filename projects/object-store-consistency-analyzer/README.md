# Object Store Consistency Analyzer

A bounded, trace-driven analyzer for S3-compatible object operation traces. It has no cloud dependency. Each JSONL event has `id`, `key`, `client`, integer `time`, and `op` (`put`, `get`, `head`, or `delete`). PUT requires `value`; events may include an explicit `version`, `observed` value for reads, and `after` operation IDs to express cross-client causality.

Run with `cargo run --offline -- --profile strong fixtures/stale-read.jsonl`. The CLI accepts `strong`, `read-after-write`, or `eventual` and emits one stable JSON report. In strong mode, causality comes from per-client event order and transitive `after` links; weaker profiles only promise same-client read-after-write. Findings include compact operation ID witnesses. Input is limited to 64 KiB per line, 100,000 events, 1 KiB keys, 16 KiB values, and 64 direct causal links per event.

The fixture set covers successful read-after-write, stale visibility, conflicting version identifiers, and a value returned after a causally prior delete. HEAD has the same visibility observation semantics as GET; omit `observed` to model a missing object.
