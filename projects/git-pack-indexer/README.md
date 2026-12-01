# Git Pack Indexer

`git-pack-indexer` is an offline, bounded inspector for Git packfiles (`.pack`) and version 2 pack indexes (`.idx`). It reads local files only. It does not invoke Git hooks, contact remotes, or check out objects.

The inspector checks pack framing and trailer checksums, validates index fanout and sorted object IDs, and verifies index offsets and pack checksum linkage. Optional object inflation and delta-chain checks are subject to explicit object-size and chain-depth limits.

## Usage

```text
git-pack-indexer inspect-pack PATH [--json] [--max-file-bytes N] [--max-objects N]
git-pack-indexer inspect-index PATH [--pack PATH] [--json] [--max-file-bytes N] [--max-objects N]
```

JSON output is deterministic and includes pack/index metadata and structured diagnostics with byte offsets. Invalid or truncated input exits nonzero and reports the first detected corruption. Limits prevent large or adversarial inputs from causing unbounded allocation or decompression.

For an independent local verification, create a repository with objects, run `git repack -ad` and `git verify-pack -v .git/objects/pack/*.idx`, then inspect the corresponding `.pack` and `.idx` files with this tool. The reported object count and pack checksum linkage should agree with Git's output.

## Development

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```
