# Rust Macro Expansion Cost Analyzer

This standalone CLI analyzes bounded JSON snapshots of Rust macro call sites and compiler expansion statistics. It attributes each record to the source crate and one-based source location, reports per-crate totals and ranked hotspots, and compares snapshots by stable source location. Expansion size and duration fields are measured only when supplied; missing measurements stay `null` and diagnostics explain absent expansion records. The `cost_estimate` is a clearly labeled size proxy, not compile time.

The input is intended for normalized call-site and expansion records collected by a Cargo/compiler integration or another artifact exporter. The analyzer does not parse Rust source or compiler text output, since those formats do not provide reliable attribution. Schema version 1 rejects unknown fields, malformed locations, duplicate IDs, unknown statistic references, and documents above 8 MiB.

```sh
cargo run --offline -- fixtures/baseline.json
cargo run --offline -- --compare fixtures/baseline.json fixtures/candidate.json
```

The comparison marks a newly measured hotspot as `new`; otherwise it reports positive byte or invocation deltas as `regressed`. A hotspot still missing measurements is omitted from deltas. Output is deterministic JSON with sorted crate totals, hotspots, diagnostics, and changes.

Input example:

```json
{
  "schema_version": 1,
  "crate_name": "app",
  "call_sites": [{
    "id": "src-main-12-5", "crate_name": "app", "macro_name": "vec!",
    "file": "src/main.rs", "line": 12, "column": 5
  }],
  "expansion_stats": [{
    "call_site_id": "src-main-12-5", "expanded_tokens": 32,
    "expanded_bytes": 128, "nesting_depth": 1, "invocations": 1,
    "duration_ms": 0.4
  }]
}
```

Each statistic is optional so partial artifact data can be represented without inventing zero measurements. `duration_ms` is measured compiler time if provided; `cost_estimate` derives only from token and byte counts and is not a time estimate.
