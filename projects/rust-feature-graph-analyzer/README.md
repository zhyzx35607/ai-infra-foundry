# Rust Crate Dependency and Feature-Unification Analyzer

An offline analyzer for bounded Cargo workspaces. It reads the root workspace manifest and member `Cargo.toml` files, resolves local path dependencies, computes feature activation from one or more selected package roots, and reports dependency cycles, unreachable packages, and enabled optional-dependency hotspots.

## Usage

```sh
cargo run --offline -- --root fixtures/ws --package app --format json
cargo run --offline -- --manifest-path fixtures/ws/Cargo.toml --package app --format dot
```

Omitting `--package` selects the alphabetically first workspace package. Repeat `--package` to analyze multiple roots. Output is sent to stdout. JSON contains sorted packages, dependency edges with source manifest and line, feature activation explanations, cycles, unreachable packages, hotspots, and diagnostics. DOT emits the dependency graph with optional dependencies labeled.

## Supported manifest subset

The analyzer accepts explicit `[workspace].members` paths and member `[package]`, `[features]`, `[dependencies]`, `[build-dependencies]`, and `[dev-dependencies]` declarations. Dependencies must be tables with a relative `path`. Optional flags, dependency feature requests, implicit optional-dependency feature names, `dep:name`, `name/feature`, and local feature references are understood. Manifest files are limited to 1 MiB, workspaces to 512 members, and per-package feature activations to 4096.

Registry dependencies, globs, absolute dependency paths, unresolved member paths, malformed declarations, and unsupported values are reported with manifest and line diagnostics. This tool does not resolve Cargo target-specific tables, workspace-inherited dependency declarations, resolver-version distinctions, version selection, or external crates. Feature unification follows the selected local dependency closure.

## Verification

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

The committed `fixtures/ws` workspace covers transitive feature closure, optional activation, an unreachable package, a dependency cycle, and deterministic JSON/DOT output checks.
