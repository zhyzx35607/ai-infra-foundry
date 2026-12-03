# Persistent UTF-8 Rope

This standalone crate provides an immutable UTF-8 text buffer for repeated
editor-style edits. A rope is a balanced binary tree of UTF-8 leaves capped at
1,024 bytes. Each node caches byte, Unicode scalar, UTF-16 code-unit, newline,
and height metrics. Cloning a `Rope` or taking a `Snapshot` shares the tree;
insertions, deletions, splits, concatenations, and multi-edit transactions
rebuild only affected paths and boundary leaves.

Byte offsets are accepted only at UTF-8 scalar boundaries. `byte_to_unit` and
`unit_to_byte` convert among byte, scalar, and UTF-16 offsets and return a
`RopeError` for out-of-range offsets or offsets inside a UTF-8 scalar or UTF-16
surrogate pair. `Position` uses zero-based lines and UTF-16 character columns,
matching language-server protocol coordinates. Lines split on `\n`; `\r\n` is
treated as one line ending, and the byte position between its two bytes is
rejected because it has no corresponding LSP position. A trailing newline
therefore creates a final empty line.

`Transaction::apply` validates every byte range against the same snapshot,
rejects overlapping ranges (and duplicate insertions at one point), then
applies edits from right to left. A rejected transaction leaves the original
snapshot unchanged.

Run the differential verifier and edit benchmark from this directory:

```sh
cargo run --release -- verify --seed 44 --edits 30000
cargo run --release -- benchmark --seed 44 --edits 30000
```

The verifier compares each edited document and every valid coordinate
conversion with a `String` oracle, checks retained snapshots, and includes
supplementary Unicode. The benchmark reports allocator calls, requested
allocation bytes, bytes copied into leaf strings, final tree height, and
elapsed time. The copied-byte counter is process-wide and intended for
single-threaded measurement.

Run the crate checks with:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release
```
