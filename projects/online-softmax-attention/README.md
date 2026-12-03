# Memory-Bounded Tiled CPU Attention

This directory contains a self-contained Rust crate for scaled dot-product attention on batched heads. The tiled kernel streams key/value blocks and keeps a running row maximum, normalization sum, and weighted-value accumulator. It does not allocate a full query-by-key score matrix. The independent dense f64 oracle materializes that matrix for verification.

Inputs are contiguous f32 arrays in `(batch, heads, sequence, head_dim)` order. Query and key/value sequence capacities may differ. `query_lengths` and `key_lengths` provide one valid length per batch item. Causal masking uses the top-left convention, where query position `i` can attend to key positions `j <= i`. The scale is `1 / sqrt(head_dim)`. Queries beyond their explicit length and fully masked rows return exact zeros.

The kernel computes logits, online softmax state, and output accumulation in f64, then returns f32 output. This keeps finite f32 inputs with large dot products numerically stable. The dense oracle independently computes f64 scores and output.

`scratch_high_water_bytes` reports peak live heap bytes allocated during the tiled kernel scope. Input buffers and the returned output are allocated outside that scope. Scratch consists of a `query_tile_size * key_tile_size` score tile, two row-state arrays, and a query-tile output accumulator. Its size depends on the configured tiles and head dimension, rather than the full sequence lengths.

## Run

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release
cargo run --release -- verify --seed 45 --cases 200
cargo run --release -- bench --lengths 256,512,1024 --head-dim 64 --tile 64
```

The verifier compares every result with the dense f64 oracle using `atol=3e-5` and `rtol=3e-5`. It exercises varied batches, head counts, causal masks, explicit sequence lengths, empty sequences, uneven tile boundaries, and large finite logits. The benchmark reports throughput, allocator-measured scratch high-water, input/output storage, dense temporary score storage, and estimated dense-versus-tiled peak memory.
