# Rust Macro Expansion Cost Analyzer

This standalone CLI analyzes version 1 JSON snapshots of Rust macro call sites and expansion statistics. It aggregates expansion sizes and nesting depth by call site and crate, reports missing data, and compares two snapshots for new or growing hotspots. JSON output is deterministic.

The bounded JSON parser and CLI are self-contained and use only the Rust standard library. The parser reads at most 8 MiB, limits call sites to 50,000 and expansion records to 100,000, and limits strings to 4 KiB. It rejects unsupported top-level or artifact fields, invalid references, duplicate call-site identities, zero-based locations, excessive nesting, and malformed JSON. Cargo metadata package records may retain the additional fields emitted by `cargo metadata`.

## Commands

Run from this directory:

```sh
cargo run --offline -- fixtures/baseline.json
cargo run --offline -- --compare fixtures/baseline.json fixtures/candidate.json
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

The CLI accepts one input file for analysis or `--compare BASELINE CANDIDATE` for comparison. It writes a JSON report to stdout and returns a nonzero exit status for invalid input. `fixtures/malformed.json` has an unsupported top-level field and must be rejected.

## Version 1 input

All paths are relative to `cargo_metadata.workspace_root` when supplied, otherwise relative to the workspace root known by the exporter. Use normalized `/` separators. A call-site ID is unique within the document and expansion records refer to it. Line and column values are one-based. The analyzer attributes hotspots by package, source file, location, and macro path, not by compiler-specific textual expansion output.

```json
{
  "schema_version": 1,
  "cargo_metadata": {
    "workspace_root": ".",
    "packages": [{
      "id": "demo@0.1.0",
      "name": "demo",
      "version": "0.1.0",
      "manifest_path": "Cargo.toml"
    }]
  },
  "call_sites": [{
    "id": "vec-main",
    "package_id": "demo@0.1.0",
    "macro_path": "std::vec",
    "kind": "bang",
    "source_file": "src/main.rs",
    "line": 8,
    "column": 14,
    "parent_call_site_id": null
  }],
  "expansion_stats": [{
    "call_site_id": "vec-main",
    "provenance": "measured",
    "expanded_tokens": 80,
    "expanded_nodes": 40,
    "max_expansion_depth": 1,
    "duration_us": 800
  }],
  "unsupported": [],
  "diagnostics": []
}
```

`call_sites` describe attributed invocations. `expansion_stats` may be absent for a call site, in which case the report records missing statistics and emits a diagnostic. `provenance` is either `measured` or `estimated`. The optional `expanded_tokens`, `expanded_nodes`, and `max_expansion_depth` are counts. `duration_us` is a measured duration from zero through 10^15 microseconds when the artifact exporter can measure it. Estimated size and depth remain separate from measured totals. The analyzer does not infer compile time from expansion size.

`unsupported` records syntax or artifact cases the exporter could not attribute. Each item has a `code` and `message` and may include `source_file`, `line`, and `column`. `diagnostics` carries additional exporter messages. The analyzer does not parse Rust source or infer expansions from ordinary compiler logs. Rust compiler artifacts and Cargo metadata do not consistently expose per-call-site time, so elapsed cost is unavailable when `duration_us` is absent.

The baseline and candidate fixtures include measured and estimated statistics, a call site with missing expansion statistics, a regressed measured hotspot, and a newly introduced hotspot. Comparison reports positive growth only for metrics with matching provenance and identifies newly added call sites. Newly available or lost fields appear in `coverage_changes`. Sites without expansion data remain visible in analysis reports and do not acquire fabricated deltas.
