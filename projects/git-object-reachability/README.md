# Git Object Reachability

`git-object-reachability` reads and verifies SHA-1 loose objects, parses pack index v2 object tables, and follows commit, tag, and tree references from one or more roots. Its report sorts object ids and root attribution for stable JSON output, and labels stored objects as reachable, unreachable, cycle, or unsupported while reporting missing references with the roots that encountered them. Traversal and object loading are bounded by configurable object and byte limits.

The checked-in `fixtures/miniature` object directory contains a commit, tree, reachable blob, and unreachable blob for a small CLI run:

```sh
cargo run --manifest-path projects/git-object-reachability/Cargo.toml -- --objects projects/git-object-reachability/fixtures/miniature/objects --root "$(cat projects/git-object-reachability/fixtures/miniature/roots.txt)"
cargo test --manifest-path projects/git-object-reachability/Cargo.toml
cargo clippy --manifest-path projects/git-object-reachability/Cargo.toml --all-targets -- -D warnings
```
