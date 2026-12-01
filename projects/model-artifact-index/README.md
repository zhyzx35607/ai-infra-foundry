# model-artifact-index

A read-only scanner for local model deployments. It records normalized relative paths, sizes, modification timestamps, and streaming SHA-256 digests. Tensor files are never parsed. Hash reuse requires matching size and modification timestamp in the persisted index.

The initial metadata formats are Hugging Face `model.safetensors.index.json`, `pytorch_model.bin.index.json`, `config.json`, and `model_index.json`. Shard-index references are read from `weight_map` string values and from `shards` entries containing `filename` or `file_name`. Malformed JSON and unresolved shard references are emitted as typed diagnostics.

`scan ROOT --index PATH --report PATH` creates/updates the cache and writes deterministic JSON. `verify REPORT` exits 0 for reports without blocking diagnostics and 2 for incomplete reports. Symlinks are skipped by default. `--follow-symlinks` follows targets with canonical-directory loop detection. Depth and aggregate bytes are bounded with `--max-depth` and `--max-bytes`.
