# KV-cache placement and eviction planner

A deterministic workload replay tool for estimating transformer KV-cache capacity across devices. It calculates the key and value footprint from model dimensions and precision, then compares contiguous and paged allocation under a fixed request timeline. Reports include admission failures, peak resident bytes, allocator fragmentation, utilization, evictions, and estimated token throughput. This is a capacity planner: its estimates describe KV storage and replay outcomes, not model compute latency.

## Input

Schema version 1 is JSON. The model defines `layers`, `kv_heads`, and `head_dim`; `precision` is `fp16`, `bf16`, `fp32`, `int8`, or `int4`. The allocator selects `contiguous` or `paged` and sets `block_tokens`. Eviction selects `reject`, `lru`, or `shortest`. Devices have unique IDs, capacities, and optional reserved bytes. Requests have unique IDs, arrival time, duration, prompt tokens, and generation tokens. A request becomes eligible at `arrival_time`; its cache residency lasts for `duration`, with the total sequence length estimated as prompt plus generation tokens.

```json
{
  "schema_version": 1,
  "model": {"layers": 32, "kv_heads": 8, "head_dim": 128},
  "precision": "fp16",
  "allocator": {"kind": "paged", "block_tokens": 16},
  "eviction": {"kind": "lru"},
  "devices": [
    {"id": "gpu0", "capacity_bytes": 40000000000, "reserved_bytes": 2000000000}
  ],
  "requests": [
    {"id": "r0", "arrival_time": 0, "duration": 10, "prompt_tokens": 2048, "generation_tokens": 512}
  ]
}
```

Contiguous allocation requires a single free extent large enough for each allocation and reports unusable free extents as fragmentation. Paged allocation rounds each request up to whole token blocks and reports per-request internal slack. `reject` preserves existing residents when a new request cannot fit; `lru` and `shortest` select resident requests for eviction by oldest admission and smallest sequence, respectively. All tie breaks are deterministic. Memory arithmetic is checked for overflow, and reserved device memory is excluded from allocatable capacity.

## Run

```sh
cargo run --manifest-path Cargo.toml -- plan --input workload.json
cargo run --manifest-path Cargo.toml -- generate --seed 42 --requests 24 --devices 2 --capacity-bytes 4294967296
cat workload.json | cargo run --manifest-path Cargo.toml -- plan
```

The generator uses a seeded PRNG and emits a reproducible scenario and machine-readable JSON report. Repeat the same command to compare byte-identical output. Tune device capacity and block size to inspect how placement and eviction choices affect admission, peak residency, fragmentation, and throughput.
