# Tensor checkpoint container

This crate stores named tensor byte streams in a seekable, footer-indexed file. The library reads and writes payloads in configurable chunks. The CLI lists metadata, verifies all or one tensor, and extracts a tensor or byte range.

## Format version 1

All integers are unsigned little-endian. The 12-byte header contains the eight-byte magic `TENSOR01`, version `1` as a `u16`, and zero flags as a `u16`. Tensor payloads follow consecutively in the order supplied to the writer. The index begins immediately after the payloads. It starts with `TIDX0001` and a `u32` record count. Each name-sorted record stores `u16` name, dtype, and rank lengths, UTF-8 name and dtype, `rank` `u64` dimensions, `u64` payload offset and length, and a CRC32C checksum. The 28-byte footer contains `TEND0001`, `u64` index offset, `u64` index length, and CRC32C of the index.

Offsets are absolute from the start of the file. Readers validate checked ranges, reject overlapping payloads, enforce limits before allocating the index, and validate the sorted unique-name index. CRC32C uses the Castagnoli polynomial. Range extraction reads the full selected payload in bounded chunks to verify integrity and writes only the requested bytes.

## Usage

```text
cargo run --offline -- list checkpoint.tcc
cargo run --offline -- verify checkpoint.tcc [tensor-name]
cargo run --offline -- extract checkpoint.tcc tensor-name tensor.bin
cargo run --offline -- extract checkpoint.tcc tensor-name slice.bin --range 1024:4096
```

The library writer accepts `Writer::new(output, Limits)`, repeated `add_tensor(name, dtype, shape, declared_len, reader)` calls, and `finish()`. `Reader::open` exposes indexed entries, verification, full extraction, and range extraction. A writer must receive exactly the declared payload length. Any failure before `finish` leaves an incomplete file without a valid footer.
