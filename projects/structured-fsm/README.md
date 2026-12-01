# structured-fsm

A standalone constrained JSON decoding engine. The compiler accepts JSON Schema objects for null, booleans, strings, enums/constants, numbers/integers with minimum and maximum, arrays with item schemas and item-count bounds, and objects with named properties, required names, and boolean `additionalProperties`.

Unsupported keywords and malformed schema shapes produce path-specific compile diagnostics. String length constraints, regular expressions, references, unions, and schema-valued `additionalProperties` are diagnosed as unsupported.

`Machine::advance` consumes bytes and returns schema-checked prefix diagnostics. `legal_next_bytes` returns coalesced inclusive byte ranges. `TokenAdapter` builds token masks using token byte sequences and applies chosen tokens. Machine snapshots can restore a prior state.

Run with `cargo run -- --schema schema.json --input candidate.json`. Without `--input`, the CLI reads the candidate from standard input. Output is one JSON object reporting `complete`, `valid_prefix`, or `invalid`.
