# Multipart Upload Planner

This crate deterministically plans object-store multipart uploads against configured part-size bounds, part-count limits, concurrency limits, and a buffered-memory budget. A plan includes contiguous part boundaries, expected request and transfer costs, bounded retry waste, and retained progress after a failed part. Non-final parts honor the service minimum of 5 MiB. The final part may be smaller.

Run verification offline with `cargo test --manifest-path projects/multipart-upload-planner/Cargo.toml --offline` and `cargo clippy --manifest-path projects/multipart-upload-planner/Cargo.toml --all-targets --offline -- -D warnings`.

Plan from a model JSON file with `cargo run --quiet --manifest-path projects/multipart-upload-planner/Cargo.toml --offline -- plan projects/multipart-upload-planner/fixtures/small.json`. `search_candidates` bounds a uniform search of legal part sizes, with endpoints and the memory boundary added. The objective minimizes expected transferred bytes plus a fixed 64 KiB-equivalent request cost per expected request. Retry waste assumes each non-final part independently incurs up to `max_retries` attempts with the supplied per-attempt retry probability.

Create a checkpoint JSON file by saving the plan's `parts` layout in application state and using the checkpoint format shown below as a resume manifest. Completed parts map their one-based part numbers to SHA-256 digests encoded as `sha256:` plus 64 hexadecimal characters. The caller must compute each digest from the exact part bytes independently before recording it; the planner validates algorithm and encoding but does not have the part bytes to recompute the digest. Checkpoint version 1 binds the upload to object size, part size, and part count.

```json
{
  "version": 1,
  "object_size_bytes": 10485760,
  "part_size_bytes": 5242880,
  "part_count": 2,
  "completed_parts": {"1": "sha256:example-digest"}
}
```

Inspect a checkpoint with `multipart-upload-planner inspect checkpoint.json`. Simulate recovering a failed part with `multipart-upload-planner recover model.json checkpoint.json 2 3`. The recovery report lists remaining part numbers, retained completed bytes, and the transfer upper bound for retrying the failed part `retries + 1` times. The CLI emits JSON to stdout and exits with status 2 for invalid input or constraints.

Fixtures cover a small upload, maximum part count, constrained buffering, and infeasible part-count limits.
