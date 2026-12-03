# Seekable Zstandard container

This crate stores a sequence of independent Zstandard frames followed by the standard seekable-format skippable frame index. The index implementation is local: it serializes and validates frame sizes, optional low-32-bit XXH64 checksums, footer flags, exact index placement, and checked cumulative offsets. Zstandard compression uses the pinned `zstd` crate version `0.13.6`.

The writer reads an input stream in configurable frame-sized chunks, capped at 64 MiB. `pack_file_atomic` writes to a sibling temporary file, syncs it, and renames it into place only after the complete frame sequence and index have been written. The reader validates the index before access, checks each decoded frame against its declared size and checksum, limits compressed and decompressed frame sizes and range sizes, and keeps an LRU cache bounded by a configured frame count. With the default 64 MiB frame limit and four-frame cache, cached decompressed data is bounded by 256 MiB.

```text
cargo run --release -- pack --input source.bin --output source.szst --frame-size 1048576 --checksums
cargo run --release -- slice --input source.szst --offset 5000000 --length 4096 --output sample.bin
cargo run --release -- unpack --input source.szst --output restored.bin
cargo run --release -- verify --seed 1712 --cases 1000 --exercise-corrupt-index --assert-range-equivalence
cargo run --release -- benchmark --input-mib 64 --queries 1000 --range-bytes 4096
```

`verify` and `benchmark` create deterministic data and remove their temporary containers when finished. Both compare range reads with the uncompressed reference; benchmark output reports compressed bytes read, decompressed bytes produced, frame decodes, and cache hits.
