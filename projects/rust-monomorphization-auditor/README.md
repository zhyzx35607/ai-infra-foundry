# Rust Generic Monomorphization Cost Auditor

An offline source-level estimator for generic growth. It parses `.rs` files with pinned `syn` 2.0.104, skips symlinks, `.git` and `target`, caps traversal at 2,000 files, and ignores files larger than 2 MiB.

```sh
cargo run --offline -- projects/my-crate/src --format text
cargo run --offline -- projects/my-crate/src --format json
```

Reports count distinct explicit turbofish type-argument sets observed at generic function paths, identify generic declarations and nested generic type paths, and flag macro or unresolved call sites as uncertain. Findings include source locations and evidence paths and use deterministic ordering. The aggregate is per scanned source tree.

This is an early source signal, not a compiler model. It does not invoke Cargo or rustc, expand macros, resolve names, solve traits, infer types, model target cfgs, or inspect generated binaries. Inferred generic arguments and cross-crate uses can be missed; same-name symbols can be confused. Counts should guide review rather than predict final code size.
