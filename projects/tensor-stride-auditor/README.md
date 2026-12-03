# Tensor Stride Auditor

`tensor-stride-auditor` is a deterministic preflight checker for byte-addressed tensor views. It validates reachable ranges with checked arithmetic and reports invalid layouts, out-of-bounds ranges, writable aliases, read-only overlap, and unsafe dtype reinterpretations.

Run it with one JSON manifest path:

```sh
cargo run --offline --manifest-path projects/tensor-stride-auditor/Cargo.toml -- projects/tensor-stride-auditor/fixtures/contiguous.json
```

The CLI prints a JSON report. Exit status is `0` for a clean manifest, `1` when findings are present, and `2` for input or manifest parsing errors.

## Manifest format

```json
{
  "tensors": [
    {
      "name": "matrix",
      "storage": { "id": "allocation-0", "bytes": 24, "element_bits": 32 },
      "view": {
        "offset": 0,
        "shape": [2, 3],
        "strides": [12, 4],
        "element_bits": 32,
        "writable": true
      }
    }
  ]
}
```

Offsets and strides are signed byte counts; `shape` dimensions are unsigned element counts. Nonempty offsets and strides on nontrivial dimensions must align to the view element width. Negative strides are supported when the offset points at the view's first logical element. Zero strides are supported for broadcasts, but a writable broadcast is reported as an internal write alias.

Storage IDs identify shared allocations and must carry consistent byte extents and optional source `element_bits`. When source width is supplied, a differing view width requires `reinterpret: true`; the analyzer accepts it only when the target width is byte-aligned throughout the view and the storage extent is compatible. Omitting source `element_bits` is allowed for ordinary views but cannot establish a safe reinterpretation.

Ranges in reports are half-open `[start, end)` byte ranges. Alias witnesses include logical indices and the actual element byte ranges that intersect. Read-only overlaps are reported separately from conflicts involving a writable view.

Input is capped at 4 MiB, 10,000 tensors, and rank 32. Exact sparse alias analysis has a bounded enumeration budget and pairwise comparisons have a 10,000-pair cap; when either limit is reached, the report contains `analysis_limit` instead of claiming that an unverified alias exists or that the layout is safe. Dense views use their exact interval representation without enumerating elements.

## Fixtures

The `fixtures/` directory covers a contiguous tensor, a transposed view, element-count overflow, an out-of-bounds range, and a writable alias conflict.
