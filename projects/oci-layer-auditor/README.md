# OCI Layer Auditor

`oci-layer-auditor` analyzes a local OCI image layout without extracting layer contents or contacting a registry. It verifies descriptor sizes and SHA-256 digests, streams uncompressed or gzip-compressed tar layers, applies file and opaque whiteouts, and emits deterministic JSON findings with layer provenance.

Run it with Go 1.22 or newer.

```sh
go run ./cmd/oci-layer-auditor --layout ./oci-layout-dir
```

For multi-platform indexes, select an image manifest with `--os linux --architecture amd64` and an optional `--variant`. Configure sensitive path prefixes with one or more comma-separated `--sensitive-path` values. Limits are configurable with `--max-manifest-bytes`, `--max-blob-bytes`, `--max-layer-bytes`, `--max-entries`, and `--max-file-bytes`.

Findings include overwritten and duplicate payloads, oversized regular files, unsafe archive paths, configured sensitive paths, and final-file byte attribution to the supplying layer. Whiteouts affect final state, while findings retain the layer that introduced or removed a path.

```sh
go test -race ./...
go vet ./...
```
