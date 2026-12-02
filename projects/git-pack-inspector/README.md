# Git Pack Inspector

`git-pack-inspector` audits Git pack structure without invoking Git or extracting a repository. It checks pack v2/v3 headers, bounded object headers and zlib streams, declared versus inflated sizes, reference-delta object IDs, offset-delta base locations, and the pack SHA-1 trailer. It resolves delta dependencies using computed Git object IDs and trusted v2 index IDs, reconstructs delta chains, and reports chain depth, cumulative reconstruction work, missing bases, cycles, and chains beyond `max_delta_depth`. Optional v2 pack indexes are checked for fanout/count, object-offset correspondence, pack checksum correspondence, and index checksum.

The parser streams input into a bounded buffer capped by `max_pack_bytes`, inflates into a fixed-size scratch buffer, and applies object-count, per-object, and aggregate inflated-size limits. It reports dependency metadata without resolving delta instructions or requiring base objects.

```sh
cargo test --manifest-path projects/git-pack-inspector/Cargo.toml --offline
cargo clippy --manifest-path projects/git-pack-inspector/Cargo.toml --offline -- -D warnings
cargo run --manifest-path projects/git-pack-inspector/Cargo.toml -- fixture /tmp/sample.pack
cargo run --manifest-path projects/git-pack-inspector/Cargo.toml -- inspect /tmp/sample.pack
printf '{"pack":"/tmp/sample.pack"}\n' | cargo run --manifest-path projects/git-pack-inspector/Cargo.toml -- jsonl
```

The fixture command writes a valid synthetic pack containing a blob and a reference delta. JSONL mode accepts one object per line with a `pack` path and optional `index` path. Each record produces an `ok` result with audit data or a structured error. Delta payloads are structurally reconstructed for analysis, with object-size, aggregate reconstructed-byte, and chain-depth bounds applied to the result.
