# jsonl-spill-sort

A stable external sorter for JSON Lines files. It parses one record at a time, spills sorted binary runs once the in-memory batch reaches its configured budget, and merges them with bounded fan-in. Sort keys can be nested paths (`meta.score`) and typed as `string`, `number`, or `bool`. Missing and JSON null keys use the selected `--nulls first|last` policy. Malformed JSON, oversized records, and wrong-typed keys fail by default; `--malformed skip` skips those records explicitly.

```text
cargo run --manifest-path projects/jsonl-spill-sort/Cargo.toml -- \
  input.jsonl output.jsonl --key meta.score --key-type number \
  --memory-bytes 67108864 --max-record-bytes 1048576 \
  --temp-disk-bytes 2147483648 --fan-in 32 --temp-dir /scratch
```

The CLI reports input/output/skipped counts, number of created runs, merge passes, cumulative spill bytes, peak accounted batch bytes, and a deterministic FNV-1a checksum over output bytes. Run files are private to the process and removed after a successful merge; interrupted runs can be inspected and removed from the configured temporary directory. The memory limit accounts for buffered raw record bytes plus a fixed per-record estimate; merge memory is bounded by fan-in and the maximum record size.
