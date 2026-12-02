# Reproducible SBOM Resolver

A bounded, deterministic Rust library and CLI for resolving Cargo `Cargo.toml`/`Cargo.lock` and npm `package.json`/lockfile v2 or v3. It emits a versioned normalized graph, CycloneDX 1.5 JSON, or SPDX 2.3 JSON. Components and edges are sorted, dependency source locations are retained, lockfile edges are marked transitive, and manifest edges are marked direct. Missing or ambiguous references become diagnostics. Malformed input exits with status 2.

Run `cargo run --manifest-path Cargo.toml -- fixtures/Cargo.lock --manifest fixtures/Cargo.toml --format cyclonedx`. The CLI also accepts a request document named `request.json` with `api_version`, `lockfile`, optional `manifest`, and optional `format` fields. Paths in a request are relative to its containing directory.
