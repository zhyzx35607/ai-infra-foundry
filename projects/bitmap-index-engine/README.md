# Bitmap Index Engine

A dependency-free Rust library and benchmark CLI for adaptive compressed bitmap indexes. Values are partitioned by their upper 16 bits. Each partition chooses the smallest suitable representation: sorted 16-bit array, 1024-word bitmap, or inclusive runs. `and`, `or`, and `and_not` operate on machine words and return normalized adaptive containers; `intersection_cardinality` counts matching bits without materializing an output bitmap.

`BitmapIndex::build` accepts nullable integer and categorical columns of equal length. Its dictionary is sorted lexicographically and independent of input row order. Nulls are available as the reserved `"\0NULL"` lookup value. Values in the integer dictionary use their decimal string representation.

The `RBM1` binary format is little-endian, sorted by container key, and deterministic. It stores the representation tag, payload count, and encoded array values, bitmap words, or run bounds. Decoding rejects malformed ordering, truncation, trailing data, and non-canonical representations.

Run the tests and strict lint offline:

```sh
cargo test --manifest-path projects/bitmap-index-engine/Cargo.toml --offline
cargo clippy --manifest-path projects/bitmap-index-engine/Cargo.toml --offline --all-targets -- -D warnings
```

The reproducible CLI takes row count, query count, and a fixed 64-bit seed:

```sh
cargo run --manifest-path projects/bitmap-index-engine/Cargo.toml --offline -- bench 100000 1000 42
```

It reports build time, query operations per second, encoded index bytes, and match count. Before reporting success it compares the bitmap result to a scalar evaluation and checks a serialized bitmap round trip.
