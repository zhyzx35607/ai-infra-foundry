# OCI Layer Repack Planner

This CLI reads a bounded JSON document containing an OCI image manifest and file metadata, then proposes a deterministic layer layout. It does not open or modify image blobs. File records can include `layer`, `digest`, `churn` and `reuse` (each score in `[0,1]`), and an `after` list of paths that must precede the record.

```sh
cargo run --manifest-path projects/oci-layer-repack-planner/Cargo.toml -- --input scenario.json
```

The report compares manifest layer bytes and known file placement with the proposed layout. Repeat-pull bytes are unique bytes multiplied by `repeatPulls`. Content deduplication is only credited for repeated file digests; absent digests and source layers produce warnings. Ordering is represented by precedence edges and cycles are rejected. `--max-input-bytes`, `--max-files`, `--max-layers` and `--max-layer-bytes` bound resource use and output.

Synthetic behavioral scenarios are covered by the crate tests.
