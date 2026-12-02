# Paged Bitmap Index

A compact `u32` set using high-16-bit containers. Containers select sorted arrays, 8 KiB bitmaps, or inclusive runs according to encoded payload size. The versioned little-endian page format carries a CRC-32 per page and validates all lengths and canonical ordering before allocation.

Run the suite with `cargo test --all-targets`. Strict lint is `cargo clippy --all-targets -- -D warnings`.

The seeded benchmark accepts `seed`, `repeats`, and `identifier_count`, with defaults `357`, `5`, and `100000`. It reports logical container memory, encoded size, and average nanoseconds per union, intersection, difference, and membership query for sparse, clustered, and dense workloads. For example, `cargo run --release -- 357 20 1000000`.
