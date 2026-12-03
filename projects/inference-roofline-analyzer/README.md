# Transformer Inference Roofline Analyzer

This standalone Rust CLI estimates transformer inference work and memory movement from a versioned JSON workload and hardware profile. It reports operation-level FLOPs, activation/weight/KV-cache traffic, arithmetic intensity, estimated execution time, and compute-, bandwidth-, or capacity-bound classifications without requiring accelerator hardware.

The estimates are analytical. They model dense matrix operations, causal attention, normalization, and KV-cache reads/writes from the supplied dimensions and dtypes. They do not model kernel launch overhead, sparsity, quantization scales/metadata, fused-kernel traffic reduction, or runtime scheduling. Treat results as a transparent roofline estimate rather than a latency prediction.

## Build and run

```sh
cargo run --locked --manifest-path projects/inference-roofline-analyzer/Cargo.toml -- workload.json
```

The CLI writes a pretty-printed machine-readable JSON report to standard output and diagnostics to standard error. Omit the file argument to read the workload from standard input. Both input modes are limited to 32 MiB. The formal JSON Schema is [schema/workload-v1.schema.json](schema/workload-v1.schema.json), and [fixtures/hand-calculated.json](fixtures/hand-calculated.json) is exercised by an integration test. For example, save the following as `workload.json` and pass it as the argument:

```json
{
  "schema_version": 1,
  "name": "decode-step",
  "hardware": {
    "name": "example-accelerator",
    "peak_compute_flops_per_second": 100000000000000,
    "memory_bandwidth_bytes_per_second": 2000000000000,
    "memory_capacity_bytes": 80000000000
  },
  "layers": [
    {
      "name": "layer-0",
      "attention": {
        "batch_size": 1,
        "query_tokens": 1,
        "context_tokens": 128,
        "hidden_size": 4,
        "query_heads": 2,
        "kv_heads": 1,
        "head_dim": 2,
        "dtype": "f16",
        "kv_dtype": "f16"
      },
      "mlp": {
        "batch_size": 1,
        "tokens": 1,
        "hidden_size": 4,
        "intermediate_size": 16,
        "dtype": "f16"
      },
      "normalization": {
        "batch_size": 1,
        "tokens": 1,
        "hidden_size": 4,
        "dtype": "f16"
      }
    }
  ]
}
```

## Workload format

Schema version 1 has top-level `schema_version`, `name`, `hardware`, and `layers` fields. Hardware specifies its name, peak FLOPs per second, memory-bandwidth bytes per second, and memory capacity in bytes. Each named layer may contain one or more of `attention`, `mlp`, and `normalization`. The report retains operation-level and per-layer detail so each estimate can be traced to its inputs.

Attention requires positive batch, query-token, hidden-size, query-head, KV-head, and head-dimension values; `context_tokens` may be zero. It is the cached prefix length before this query chunk. Query position `i` attends to that prefix and the first `i + 1` tokens in the chunk, so the total causal query/key positions are `query_tokens * context_tokens + query_tokens * (query_tokens + 1) / 2`. KV reads follow those positions, new KV writes cover the query chunk, and reported cache residency covers `context_tokens + query_tokens`. The hidden size must equal `query_heads * head_dim`, and query heads must be divisible by KV heads. MLP and normalization inputs specify batch size, token count, and hidden size. Dtypes are `f32`, `f16`, `bf16`, `int8`, and `int4`. Int4 values use packed half-byte storage, rounded up for odd element counts.

The estimates cover dense attention projections and score/value work, dense two-projection MLP work, and a five-FLOP-per-element normalization estimate. Activation traffic uses explicit dense-operator read/write approximations (four hidden-width activation transfers for attention, input/intermediate reads and writes for MLP, and two full tensor passes for normalization); it excludes attention score/probability materialization. Weight traffic counts dense matrix weights without biases or normalization parameters. Arithmetic intensity is FLOPs divided by estimated bytes moved. Capacity classification compares summed layer weights and attention KV-cache residency with hardware memory capacity. Compute and memory time estimates use the single supplied peak compute rate and memory bandwidth; operation time is estimated as the larger of the two. The model does not account for dtype-specific peak rates.

The analyzer rejects unsupported schema versions, empty workloads/layers, non-positive dimensions or hardware rates, invalid attention head layouts, and arithmetic overflow.
