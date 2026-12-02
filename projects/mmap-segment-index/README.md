# mmap-segment-index

Immutable version 1 sorted-key segments with a sparse first-key index and memory-mapped reads. Keys and values are arbitrary byte strings in the library. The CLI accepts UTF-8 tab-separated input, where each line contains `key<TAB>value`.

```sh
cargo run --manifest-path projects/mmap-segment-index/Cargo.toml -- build rows.tsv rows.seg --block-size 4096
cargo run --manifest-path projects/mmap-segment-index/Cargo.toml -- get rows.seg customer-17
cargo run --manifest-path projects/mmap-segment-index/Cargo.toml -- range rows.seg customer-10 customer-20 --limit 100
cargo run --manifest-path projects/mmap-segment-index/Cargo.toml -- inspect rows.seg
```

Version 1 uses strictly increasing nonempty keys of at most eight bytes because each sparse index entry stores its block's first key inline. Open validates header, index, block checksums, record bounds, global ordering, and declared entry counts. Default limits cap block size at 16 MiB and indexed blocks/entries at four million. Ranges use inclusive start and exclusive end bounds.
