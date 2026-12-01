# OCI Layer Forensics

A bounded Rust analyzer for gzip-compressed tar image layers. It reconstructs effective regular files, reports add/replace/delete and OCI whiteout operations, records source layer provenance, and flags duplicate archive paths. Image content is never extracted to disk or executed.

The library accepts OCI manifest JSON with a map of digest-to-blob bytes through `analyze_manifest`. The CLI accepts a Docker-save directory containing `manifest.json` and referenced layer tarballs, or a single gzip-compressed tar layer.

```sh
cargo run --manifest-path projects/oci-layer-forensics/Cargo.toml -- projects/oci-layer-forensics/fixtures
cargo run --manifest-path projects/oci-layer-forensics/Cargo.toml -- layer.tar.gz --max-expanded 1048576
```

Limits cover compressed bytes per layer, decompressed tar bytes per layer, entries, path byte length, and path nesting. Failures return typed `AnalyzeError` values from the library and a nonzero CLI exit status. JSON output uses sorted file maps and stable layer/archive order.
