# Structured Log Redactor

Reads newline-delimited JSON records from stdin and writes redacted JSONL to stdout. Each record is buffered independently and rejected if it exceeds `--max-record-bytes` or `--max-nesting`. A failure exits with status 2 and writes a value-free error to stderr. On success stderr contains aggregate counters and audit diagnostics containing record numbers, category names, and rule identifiers.

Path rules use dot-separated object keys and traverse arrays at any path segment. Path rules run first. Pattern rules then run in command-line order, with at most the first matching rule applied to each string value. The built-in ordered patterns match `@` and `sk-`.

```sh
cargo run --locked -- --path user.email --pattern credential=token_
```

Options are `--path PATH`, `--pattern NAME=NEEDLE`, `--mask TEXT`, `--max-record-bytes N`, and `--max-nesting N`. Malformed, oversized, or over-nested input stops processing and returns a nonzero status.
