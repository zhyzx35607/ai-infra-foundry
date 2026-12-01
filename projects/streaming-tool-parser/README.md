# streaming-tool-parser

An incremental decoder for text streams containing explicit tool-call envelopes.
The wire representation is `<tool_call>{"name":"lookup","arguments":{"id":7}}</tool_call>`.
Text outside envelopes is emitted as UTF-8 text. The call name and argument fragments
are emitted as they arrive; the completion event is emitted only after the closing tag
and strict JSON validation.

`Decoder::feed` accepts arbitrary byte chunks. `Limits` bounds total input, nesting,
call count, and the retained envelope used for completion validation. `finish` reports a truncated envelope as a structured
error and stores diagnostics for invalid UTF-8 and truncated calls.

The CLI reads JSONL objects with either a `data` string field or a `bytes` array
of byte values and writes one event per
JSONL line. `cargo run --manifest-path Cargo.toml -- bench` runs a deterministic
seeded fragmentation benchmark and prints throughput, peak retained bytes, and
event totals.
