# Model Shard Fetch Planner

A provider-independent Rust library and CLI for validating versioned shard manifests, reconciling a local inventory, and emitting deterministic fetch plans. Transport and credentials remain outside the planner.

Manifest JSON uses version 1 with a model name and an array of shard records. Each record supplies a unique id and relative destination path, positive byte size, SHA-256 digest, and ordered mirror URLs.

```json
{
  "version": 1,
  "model": "example/model",
  "shards": [
    {"id":"part-1", "path":"weights/part-1.bin", "size":128, "sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "mirrors":["https://mirror.example/part-1"]}
  ]
}
```

Commands are `validate MANIFEST`, `reconcile MANIFEST --root DIR`, and `plan MANIFEST --root DIR --budget-bytes N --concurrency N [--state FILE] [--state-out FILE]`. Use `-` as the manifest path to read JSON from standard input. Plans report ordered mirrors after filtering any URLs listed as unavailable in the optional state. State JSON contains `completed` and `unavailable_mirrors` arrays. `--state-out` writes the state snapshot from the emitted plan for an executor to update and reuse.

Planning prioritizes missing shards, then digest mismatches, then size mismatches. Ties are resolved by shard id. The byte budget limits the sum of scheduled shard sizes. Concurrency is recorded as a transport constraint for the executor.
