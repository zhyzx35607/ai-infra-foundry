# Dependency Provenance Auditor

An offline auditor for a declared dependency graph and local provenance records. It compares package identity, source, and artifact SHA-256 digest for every direct and transitive package. Findings are sorted deterministically and the CLI exits 1 when policy findings exist, 2 for invalid input or I/O errors, and 0 for a clean audit.

## Input schemas

Both JSON documents use `schema_version: 1`. Unknown fields are rejected. The lock graph has `roots` and `packages`, with each package containing a unique `id`, `source`, 64-character hexadecimal `digest`, and dependency IDs. Provenance has `records`, with each record containing `package_id`, `source`, `artifact_digest`, relative `artifact_path`, and `attestation_id`. Paths reject absolute paths, backslashes, empty components, `.` and `..`. Inputs are limited to 16 MiB each, records to 100,000 per document, text fields to 4096 bytes, and artifact paths to 1024 bytes.

Stable finding codes are `LOCK_ROOT_MISSING`, `LOCK_DEPENDENCY_MISSING`, `PROVENANCE_MISSING`, `PROVENANCE_CONFLICT`, `SOURCE_MISMATCH`, `DIGEST_MISMATCH`, and `PROVENANCE_UNREFERENCED`.

```sh
cargo run --offline -- lock-graph.json provenance.json --pretty
cargo test --offline
cargo clippy --offline -- -D warnings
```

`fixtures/valid-chain.lock.json` and `fixtures/valid-chain.provenance.json` form a valid transitive chain. Pair the lock graph with `fixtures/policy-violations.provenance.json` to exercise source mismatch, digest mismatch, missing transitive attestation, and an unreferenced record.
