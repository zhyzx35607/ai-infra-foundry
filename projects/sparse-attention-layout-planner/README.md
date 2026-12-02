# Sparse Attention Layout Planner

Analyzes block-sparse attention layouts for ragged sequence batches. The library provides validated local-window, global-token, and explicit block patterns. The CLI accepts JSON on stdin or from a file and emits deterministic JSON reports.

```json
{
  "mode": "sweep",
  "sequence_lengths": [17, 31],
  "patterns": [{"kind":"local_window","radius_blocks":1}],
  "block_sizes": [4, 8, 16]
}
```

Run with `cargo run --manifest-path projects/sparse-attention-layout-planner/Cargo.toml -- request.json`.

## Metric assumptions

Each enabled block edge schedules a complete block tile. `covered_token_pairs` counts those full allocated tiles, including edge padding. `useful_token_pairs` clips both tile axes to the true sequence length. `padding_token_pairs` is their difference. Global token count is rounded up to a count of leading token blocks, which attend to every block and receive attention from every query block in addition to the local window. Explicit blocks are directed `(query_block, key_block)` pairs and must be unique and in range for the largest sequence in the batch.

Operation estimates assume one head with dimension equal to sequence length for this analytical model. QK and AV each use two scalar multiply-add operations per useful pair per dimension. The softmax proxy is five scalar operations per useful pair. Estimated traffic assumes f32 Q/K/V, no cache reuse, and charges `4 * (3 * sequence_length + 2 * useful_token_pairs)` bytes per sequence. Reduction, indexing, kernel launch, and metadata traffic are excluded.
