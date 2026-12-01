# Conservative Prompt Token-Cost Estimator

This Rust library and command-line tool estimate prompt input tokens before a request is sent. The built-in tokenizer provides a deterministic conservative heuristic without loading a model tokenizer. Applications with their own tokenizer can implement the `Tokenizer` trait and use the same accounting pipeline.

## Input

The CLI reads one JSON request per line from standard input. Each request may contain `messages` and `tools` arrays. Message content is an array of typed parts. Text parts are counted by the tokenizer. Image, audio, and video parts supply an explicit `tokens` count because their token cost depends on model and media processing settings.

```json
{"messages":[{"role":"user","content":[{"type":"text","text":"Summarize this image"},{"type":"image","tokens":768}]}],"tools":[{"name":"search","description":"Search documents","parameters":{"type":"object","properties":{"query":{"type":"string"}}}}]}
```

Each tool's name, description, and serialized `parameters` value contributes to the tool-schema count.

## Run

From this directory, run `cargo run --release -- --context-limit 8192 < requests.jsonl`. The default context limit is 8192. The command emits one JSON result per input line. Malformed requests produce an `error` field. A request exceeding the limit produces `fits: false` and a nonzero process exit status after all lines have been processed.

## Accounting

The result reports `message_framing`, `text`, `multimodal`, and `tool_schemas` separately. Message framing adds four tokens per message plus tokenizer counts for the role, optional name, and optional tool-call ID. The conservative tokenizer estimates one token per four UTF-8 bytes, rounded up, plus one token per non-ASCII Unicode scalar. The estimator adds a 25% uncertainty margin, rounded up, to its subtotal. This is a heuristic rather than a model-specific tokenizer result.

A custom tokenizer can implement `Tokenizer::count`. Implement `exact` as `true` when its counts are exact for the target model. Exact results omit the uncertainty margin. Totals use checked arithmetic and return an error on overflow. `overflow_tokens` reports the number of estimated tokens above the requested context limit.

## Test

Run `cargo test` from this directory.
