# Structured Log Redactor

`structured-log-redactor` reads newline-delimited JSON from stdin and writes compact, valid JSONL to stdout. It buffers at most one bounded input record and one bounded transformed record at a time. JSON nesting, input bytes, and serialized output bytes have independent limits. A record is written only after parsing, policy evaluation, and bounded serialization complete.

By default, malformed, oversized, over-nested, and over-output-limit records stop processing. `--skip-invalid` discards those records and continues. Diagnostics are emitted incrementally as JSONL on stderr. Finding entries contain the record number, category, rule identifier, JSON Pointer path, and redaction count. Error entries contain a stable error category. Neither includes matched values. A final summary reports aggregate counters.

## Policy behavior

The default policy redacts sensitive values under common field names, including passwords, secrets, tokens, API keys, authorization and cookie headers, email addresses, phone numbers, social security numbers, birth dates, addresses, and names. Value detectors recognize syntactically valid email addresses, SSNs, private-key blocks, AWS, Google, OpenAI, and GitHub key formats, bearer tokens, and JWTs. Email and other detected values embedded in strings are replaced in place so surrounding diagnostic text remains available. Benign strings that only resemble a detector prefix are retained.

Explicit field rules use dot-separated object keys and `*` wildcards. Array indexes are traversed by wildcard rules, and arrays can also be traversed transparently. Rule names are included in audit findings.

Policy files are JSON documents. Omitted detectors remain enabled, and an omitted mode uses `[REDACTED]`.

```json
{
  "mode": {"type": "mask", "replacement": "[REMOVED]"},
  "field_paths": [
    {"name": "customer-email", "path": "customers.*.email"}
  ],
  "patterns": [
    {"name": "internal-credential", "needle": "credential-"}
  ],
  "detect_common_fields": true,
  "detect_common_patterns": true
}
```

Use `{"type":"pseudonymize","key_hex":"...","prefix":"user_","hex_chars":16}` for keyed deterministic pseudonyms. Keys must contain at least 16 bytes, encoded as hex. Pseudonyms use HMAC-SHA-256 and are stable for the same key and value.

## CLI

```sh
cargo run --offline -- --policy policy.json < input.jsonl > output.jsonl 2> audit.jsonl
```

`--path [NAME=]PATH` and `--pattern NAME=NEEDLE` add command-line rules. `--mask TEXT` selects a replacement. `--pseudonymize-key-hex HEX` selects keyed pseudonymization, with `--pseudonym-prefix TEXT` and `--pseudonym-hex-chars N` controlling its format. `--max-record-bytes N`, `--max-output-bytes N`, and `--max-nesting N` configure resource bounds. `--skip-invalid` enables bounded record skipping, while `--fail-closed` is the default. Common field or value detectors can be disabled individually with `--no-common-fields` or `--no-common-patterns`.

The crate also exposes a streaming API in `stream::process` for callers that want to supply independent limits and direct an audit writer without retaining findings across records. The original `process` API remains available with a bounded compatibility audit buffer.
