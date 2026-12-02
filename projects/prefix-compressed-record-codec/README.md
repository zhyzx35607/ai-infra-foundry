# Prefix-compressed record codec

`pcrc` stores strictly increasing byte keys and arbitrary byte values in independently checksummed blocks. The version 1 file starts with `PCRCBLK\0` and a little-endian version. Each block has a length prefix, `BLK1`, record and restart counts, the configured restart interval, restart offsets, record payload, and CRC-32/ISO-HDLC over the block body. Record lengths are unsigned varints; each record stores shared key prefix length, key suffix length, value length, suffix bytes, then value bytes. Restart records always use a zero shared prefix. A footer index stores each block's file offset, length, count, first key, and last key, followed by the footer offset and `PCRCEOF\0`.

The encoder validates strictly increasing keys and configurable key, value, and block payload limits. The indexed reader checks only candidate blocks for lookup and overlapping blocks for ranges; `verify` visits every block. The reader accepts any `Read` source and currently retains the file bytes and compact block index in memory, so callers should choose an appropriate input and limits.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release -- encode 100000 records.pcrc
cargo run --release -- inspect records.pcrc
cargo run --release -- verify records.pcrc
cargo run --release -- bench 100000
```

The benchmark reports encoded file bytes against the uncompressed concatenated key/value payload for a deterministic shared-prefix dataset. It is a compactness and throughput smoke benchmark rather than a statistical performance suite.
