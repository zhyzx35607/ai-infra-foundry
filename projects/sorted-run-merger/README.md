# sorted-run-merger

`sorted-run-merger` merges independently sorted byte-key/byte-value runs using one buffered record per input and a min-order heap. Duplicate keys are emitted in input-run order, then in original order within each run; tombstones participate in that ordering and can be suppressed with `--suppress-tombstones`. The output is published only after every frame has been read and validated.

The frame format uses the `SKWRUN01` magic, a little-endian u32 metadata byte length and UTF-8 metadata, then repeated frames containing a little-endian u32 payload length, u32 key length, u32 value length, one flags byte (bit 0 is tombstone), key bytes, and value bytes. All runs must have identical metadata. Keys use unsigned bytewise lexicographic order. Unknown flag bits, malformed lengths, truncation, descending keys, oversized frames, and incompatible metadata fail the merge.

Create runs with the library's `write_run(path, metadata, records)` helper. Merge them with:

```text
cargo run --manifest-path projects/sorted-run-merger/Cargo.toml -- \
  --output merged.run --memory-bytes 1048576 --max-frame-bytes 16777216 \
  --suppress-tombstones run-a.run run-b.run
```

The memory limit must allow at least one minimum-size frame per input. `max_frame_bytes` caps the allocation for any one frame. The CLI reports records read and written, peak records in its merge heap, and elapsed microseconds.
