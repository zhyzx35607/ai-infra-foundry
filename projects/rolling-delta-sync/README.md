# Rolling Delta Sync

`rolling-delta-sync` builds rsync-style binary deltas from a basis signature.
The signature builder reads the basis once in fixed-size blocks, records the
whole-basis SHA-256, and stores each block's offset, length, weak checksum, and
SHA-256 digest. The final partial block is retained. A byte limit rejects a
signature before its table can exceed the configured allocation cap.

The weak checksum is the standard two-part rolling sum for a window of length
`n`: `a = sum(byte[i]) mod 65536`, `b = sum((n - i) * byte[i]) mod 65536`, and
`weak = (b << 16) | a`. The matcher rolls this value by one target byte, checks
strong hashes only for weak matches, counts weak collisions, and chooses the
lowest basis offset when duplicate blocks match. Adjacent basis copies and
literal runs are coalesced.

The version 1 signature and delta encodings are little-endian. Delta headers
identify the basis by length and SHA-256; the trailer records target length and
SHA-256. Decoding bounds total bytes, target and literal sizes, basis size, and
instruction count, and validates every copy range. Applying checks the basis
before writing and checks the reconstructed target digest before success.
`apply` writes to a temporary sibling and renames it into place only after all
checks and file syncing succeed.

```text
rolling-delta-sync signature --basis BASIS --out SIGNATURE [--block-bytes N] [--max-signature-mib N]
rolling-delta-sync delta --signature SIGNATURE --target TARGET --out DELTA
rolling-delta-sync apply --basis BASIS --delta DELTA --out TARGET
rolling-delta-sync verify [--seed N] [--cases N] [--block-bytes N]
rolling-delta-sync bench [--basis-mib N] [--edit-percent N] [--block-bytes N]
```

The benchmark generates deterministic insert, delete, and move edits, verifies
byte-identical reconstruction, and reports encoded delta bytes and
`peak_buffer_bytes`. That figure sums the capacities of the signature table,
delta instruction and literal buffers, and the owned basis, target, serialized
delta, and verification output buffers that overlap during the run. It excludes
allocator metadata and operating-system page cache.

Run the project checks with:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release
cargo run --release -- verify --seed 50 --cases 1000
cargo run --release -- bench --basis-mib 64 --edit-percent 1 --block-bytes 4096
```
