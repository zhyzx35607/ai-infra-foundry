# Parallel Prefix-Scan Cost and Execution Lab

This Rust CLI compares sequential, padded Blelloch tree, and block-hierarchical exclusive/inclusive scans over seeded `i64` inputs. `--overflow error` uses checked addition and exits on overflow. `--overflow wrapping` uses two's-complement wrapping addition. Results are one JSON object per algorithm and size, including the output and an FNV-1a checksum.

The deterministic cost estimates use these conventions:

- `operation_count` counts additions performed by the selected scan, including inclusive conversion and block offset propagation. The sequential estimate is `max(n - 1, 0)`.
- `synchronization_depth` is dependency rounds. Sequential has `max(n - 1, 0)`. The tree uses its upsweep plus downsweep levels. The block model sums local tree and totals-tree levels, then includes the block-offset propagation round.
- `temporary_storage_elements` is the padded tree width for tree scan, the block totals count for block scan, and zero for sequential scan.
- `estimated_bytes_moved` assumes eight-byte integers and fixed logical traffic of 2n, 4n, or 6n plus 2 temporary elements per block for sequential, tree, and block scans respectively. It is a model estimate, not a hardware counter.

Run a reproducible comparison with:

```sh
cargo run --offline -- --sizes 0,1,17,1024,65536 --seed 42 --algorithm all --mode inclusive --overflow error --block-size 256
```

Use `--algorithm sequential`, `tree`, or `block` to select one implementation. Change `--mode` to `exclusive` or select `wrapping` overflow semantics as needed. Output checksums and modeled costs are stable for a fixed seed, size, and configuration.

Verify with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
