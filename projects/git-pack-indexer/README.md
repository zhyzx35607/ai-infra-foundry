# Git Pack Indexer

`git-pack-indexer` reads local Git packfiles and version 2 index files without invoking Git. It validates checksums, pack framing, zlib boundaries, index fanout and offsets, then resolves offset deltas and reference deltas to canonical Git object IDs. Delta application checks source/result lengths and copy/insert bounds; malformed and unresolved graphs return byte-offset diagnostics.

Resource bounds are configurable with `--input-bytes`, `--objects`, `--object-bytes`, and `--delta-depth`. The CLI emits deterministic JSON by default (`--json` selects compact JSON) for `inspect-pack`, `inspect-index`, and `lookup`.

```sh
git-pack-indexer inspect-pack objects/pack/example.pack --json
git-pack-indexer inspect-index objects/pack/example.idx --pack objects/pack/example.pack
git-pack-indexer lookup objects/pack/example.pack <object-sha1>
```

Generated fixtures are reproducible with `python3 fixtures/generate.py`. The included delta-heavy resolver benchmark is reproducible after a release build with `python3 benches/repeatable.py`; it prints pack size, run count, total time, and average time.

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
```
