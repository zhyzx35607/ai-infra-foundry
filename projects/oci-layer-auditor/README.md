# OCI Layer Auditor

`oci-layer-auditor` inspects the first image manifest in an OCI image layout without extracting layer files. It verifies descriptor sizes and SHA-256 digests, streams uncompressed or gzip-compressed tar layers, reconstructs regular-file state with OCI file and opaque whiteouts, and emits stable JSON findings.

Run it with Go 1.22 or newer.

```sh
go run ./cmd/oci-layer-auditor --layout ./oci-layout-dir
```

Limits can be set with `--max-manifest-bytes`, `--max-blob-bytes`, `--max-layer-bytes`, `--max-entries`, and `--max-file-bytes`. Errors are written to stderr with a nonzero exit status. Findings include overwritten payloads, duplicate content, oversized regular files, unsafe archive paths, and final-file byte attribution to the supplying layer.

Checks:

```sh
go test ./...
go vet ./...
gofmt -d $(find . -name '*.go' -type f)
```
