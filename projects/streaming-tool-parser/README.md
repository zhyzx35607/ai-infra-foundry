# streaming-tool-parser

An incremental decoder for text streams containing explicit tool-call envelopes.
The wire representation is `<tool_call>{"name":"lookup","arguments":{"id":7}}</tool_call>`.
Text outside envelopes is emitted as UTF-8 text. The call name and argument fragments
are emitted as they arrive; the completion event is emitted only after the closing tag
and strict JSON validation.

`Decoder::feed` accepts arbitrary byte chunks. `Limits` bounds total input, nesting,
call count, and the retained envelope used for completion validation. `finish` reports a truncated envelope as a structured
error and stores diagnostics for invalid UTF-8 and truncated calls.

The CLI replays JSONL objects with either a `data` string field or a `bytes`
array of byte values. Each object is one stream, and each decoded event is
written as a JSONL line. Replay reads standard input by default or a file path
when supplied. For example, run `cargo run --manifest-path
projects/streaming-tool-parser/Cargo.toml -- replay trace.jsonl`, or pipe JSONL
to `cargo run --manifest-path projects/streaming-tool-parser/Cargo.toml`.

Run `cargo run --manifest-path projects/streaming-tool-parser/Cargo.toml --
bench` for a deterministic seeded-fragmentation benchmark. It prints a JSON
object with byte throughput, peak decoder-buffered bytes, and the total event
count across 20,000 seeds.
