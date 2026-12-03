# Dremel Nested Column Kernel

This crate reconstructs one optional list of optional `i64` values from Dremel repetition and definition levels. It implements the bounded Parquet hybrid RLE/bit-packed level encoding and does not parse Parquet files or pages.

The schema has maximum repetition level 1 and maximum definition level 3. Definition level 0 represents a null list, 1 an empty list, 2 a null element, and 3 a present element. Repetition level 0 starts a row. Repetition level 1 continues its current non-empty list. Physical values contain only entries at definition level 3.

```text
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release -- verify --seed 166 --rows 100000 --page-sizes 1,7,128,4096
```

`verify` generates logical rows with a seeded PRNG, derives levels and physical values from those rows, then checks exact reconstruction for every page size. It also checks that malformed levels are rejected.

Encode and inspect a hybrid level stream with an explicit bit width and value count.

```text
cargo run -- encode --bit-width 2 --values 0,1,2,3,3,3,3,3,3,3,3
cargo run -- inspect --bit-width 2 --count 11 --data 03e4ff033f00
```

Reconstruct the schema's logical rows from comma-separated level streams and physical values.

```text
cargo run -- reconstruct --repetitions 0,0,0,1 --definitions 0,1,2,3 --values 42 --page-size 1
```

The result exposes list offsets, list validity, element validity, dense values, and expanded logical rows.
