# S3 Multipart Auditor

A bounded, credential-free auditor for supplied S3 multipart metadata. It reads a local JSON manifest or stdin and never contacts AWS. The JSON wire format is versioned with `format_version: 1`; unsupported versions and malformed input are rejected. A successful audit emits one JSON report with stable diagnostics (`code`, severity, implicated part numbers, message, and remediation).

```sh
cargo run -- audit --input manifest.json
cargo run -- audit < manifest.json
cargo run -- generate --kind valid
cargo run -- generate --kind incomplete
```

Synthetic kinds are `valid`, `incomplete`, `duplicated`, `reordered`, `oversized`, and `inconsistent-total`. Redirect generated JSON to a file to retain it as a fixture. Resource flags include `--max-input-bytes`, `--max-parts`, `--max-metadata-bytes`, `--max-metadata-entries`, `--max-metadata-key-bytes`, and `--max-metadata-value-bytes`. Input is read with a one-byte-over-limit sentinel so oversized input is rejected before JSON parsing.

Each manifest has an `upload_id`, optional `declared_part_count` and `declared_total_size`, `parts` (number, size, ETag, and optional caller identity), optional `completion` records, and bounded string `metadata`. The auditor checks part numbering (1–10000), duplicates and gaps, ordering, positive size, the 5 GiB maximum, the 5 MiB minimum for non-final parts, ETag presence, repeated identities, declared totals, and completion part order/ETag agreement. It uses `declared_part_count` to identify the final part when available, otherwise the highest observed part number. This tool validates supplied metadata; it cannot verify that an ETag or identity corresponds to bytes in S3.

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
```
