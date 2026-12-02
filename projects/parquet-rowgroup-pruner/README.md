# Parquet Row-Group Pruning Planner

A standalone Rust CLI that plans conservative row-group pruning from Parquet footer metadata. It seeks to and parses only the bounded footer; it does not read column data pages. Missing, malformed, ambiguous, or incomparable statistics retain the affected row group and appear as `unknown` evidence.

```sh
cargo run --offline --manifest-path projects/parquet-rowgroup-pruner/Cargo.toml -- data.parquet --predicate "age >= 21 AND active = true"
```

Predicates support `=`, `!=`/`<>`, `<`, `<=`, `>`, `>=`, `IS NULL`, `IS NOT NULL`, parentheses, `AND`, and `OR`. Literals are finite numbers, booleans, or single/double quoted strings. `--max-metadata-bytes` caps serialized footer metadata at 64 MiB by default. The parser limits expressions to 16 KiB, 4096 tokens, 128 parenthesis levels, and 256 predicate terms; the planner caps row groups at 100,000.
