# prefix-index-rs

A deterministic sorted-term dictionary with document-ID posting ranges. Format version 1 uses a 40-byte little-endian header, UTF-8 terms in byte order, fixed-width posting offsets and counts, and a 64-bit FNV-1a integrity checksum over the dictionary and posting sections. The reader validates all lengths, ordering, ranges, format version, file size, and checksum before serving queries.

The builder supports optional Unicode lowercase normalization. Duplicate policy is explicit: `merge` collects unique sorted IDs per normalized term, while `reject` errors on a repeated normalized term. JSONL input records are `["term", document_id]`. The input reader bounds each line. Prefix lookup seeks by binary search and bounds both returned terms and results.

```sh
cargo test --manifest-path projects/prefix-index-rs/Cargo.toml
cargo clippy --manifest-path projects/prefix-index-rs/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/prefix-index-rs/Cargo.toml -- build --input corpus.jsonl --output terms.pfx --lowercase --duplicates merge
cargo run --quiet --manifest-path projects/prefix-index-rs/Cargo.toml -- inspect --index terms.pfx
cargo run --quiet --manifest-path projects/prefix-index-rs/Cargo.toml -- query --index terms.pfx --prefix "rust" --limit 20 --max-terms 100
cargo run --quiet --manifest-path projects/prefix-index-rs/Cargo.toml -- bench --terms 100000 --queries 10000
```
