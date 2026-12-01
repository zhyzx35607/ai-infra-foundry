# Prompt Injection Scanner

This crate performs structural analysis of JSONL prompt assemblies. It reports risky trust and interpolation boundaries without claiming to determine whether arbitrary text is a prompt injection.

Each input line is one assembly object with an optional `id` and an ordered `components` array. Components require `text`, `trust` (`trusted` or `untrusted`), and `origin`. Optional fields are `region` (`content` or `privileged`, default `content`), `interpolation` (`none`, `delimited`, or `raw`, default `none`), and `delimiter`.

Run `cargo run --manifest-path projects/prompt-injection-scanner/Cargo.toml -- < assemblies.jsonl`. The scanner writes one JSON result per valid input line. It exits with status 1 when a finding or malformed input is present, status 2 is not used, and status 0 means every valid assembly was clean. Diagnostics are ordered by component order and rule order, and include the component path and origin.

Rules:

- `PI001` reports untrusted content in a privileged region.
- `PI002` reports instruction-like untrusted text with raw interpolation.
- `PI003` reports adjacent trusted and untrusted components joined without a delimiter.
- `PI004` reports delimited interpolation without a non-empty delimiter declaration.

`PI002` uses a small explainable phrase list. It is a heuristic for this explicit structural risk and is not a general semantic detector.
