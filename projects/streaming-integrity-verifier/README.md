# Streaming Integrity Verifier

A bounded-memory SHA-256 tree manifest tool. Files are read in configurable chunks; directory entries are walked recursively and sorted into a stable, UTF-8 slash-separated path order. Manifest format version 1 is compact canonical JSON (`format_version`, then sorted `files` entries with `path`, `size`, and lowercase SHA-256 digest). The parser rejects unknown fields, unsupported versions, unsafe/noncanonical paths, duplicate or unsorted paths, malformed digests, oversized manifests, and noncanonical JSON.

Symlinks are rejected by default. Use `--symlinks ignore` to skip links. `--exclude GLOB` can be repeated; `*` and `?` match within one path component and `**` can cross components. Excluded directories are pruned. Resource controls include `--chunk-size`, `--max-file-size`, `--max-entries`, and (verification) `--max-manifest-bytes`.

```sh
cargo run --offline -- create ./artifact --output manifest.json --exclude '**/*.tmp'
cargo run --offline -- verify ./artifact manifest.json --exclude '**/*.tmp'
```

Verification JSON reports `missing`, `unexpected`, `modified` (digest), and `metadata_mismatch` (size) findings. It exits 0 for a match, 1 for findings, and 2 for input or operational errors. The verifier hashes each observed file incrementally and retains only manifest entries and bounded read buffers.
