# Vectorized Hash Join

This crate provides a dependency-light equi-join kernel for nullable primitive and byte-slice key columns. `hash_join` probes the left input in configurable batches against a right-side build index and returns left/right selection vectors. Payload columns stay in their original buffers until a caller uses `project_payload` or materializes selected rows.

The kernel supports signed and unsigned integers, `f32`, `f64`, booleans, and byte slices. Each `Column` has a bit-packed `ValidityMask`. The default `NullKeyPolicy::NeverMatch` follows SQL null-key semantics. `MatchNulls` treats null as an equal key, including duplicate null-key matches. Floating-point signed zeros compare equal. NaN keys do not match.

The build index starts with compact linear storage and promotes to hash buckets as distinct keys accumulate. Duplicate build rows are kept in input order. `RowOrder::ProbeThenBuild` emits matches in left row order and right duplicate order, followed by unmatched right rows for a full join. `BuildThenProbe` orders matches by right row and then left row. `JoinDiagnostics` reports cardinality, unmatched and null row counts, probe batches, key type, and selected build strategy.

## CLI

The `vectorized-hash-join` binary reads object-per-line JSONL or headered CSV files. JSONL key values must use one scalar type across both inputs. CSV key types are inferred as integers, floating point, booleans, or byte strings. Empty CSV key fields represent nulls. Joined JSONL rows contain `left` and `right` objects, with JSON `null` for an unmatched side. CSV output prefixes source columns with `left.` and `right.`. The optional `--diagnostics` flag writes cardinality details to stderr.

```text
cargo run --manifest-path projects/vectorized-hash-join/Cargo.toml -- \
  --left left.jsonl --right right.jsonl --format jsonl --key id \
  --join full --null-keys never --probe-batch-width 1024 --diagnostics
```

Supported join kinds are `inner`, `left`, and `full`. The default null policy is `never`. Select `--null-keys equal` to join null keys. `--row-order probe|build` controls deterministic output order.

## Verification and benchmarks

```text
cargo test --manifest-path projects/vectorized-hash-join/Cargo.toml --all-targets
cargo bench --manifest-path projects/vectorized-hash-join/Cargo.toml --bench join_bench
```

The Criterion benchmark covers integer and byte-slice keys, three duplicate rates, and probe batch widths of 1, 64, and 512.
