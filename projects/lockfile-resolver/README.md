# Constraint-Based Package Lockfile Resolver

An offline Rust dependency resolver. It reads newline-delimited JSON commands from stdin and writes one JSON result for each command. It does not access a package server or execute package-manager operations.

## Commands

`resolve` accepts a `registry` object whose `packages` field maps names to arrays of versions. Each version has a SemVer `version`, optional `dependencies`, and optional package-level `platforms`. Dependencies carry a SemVer `requirement` and optional platform predicate. Platform predicates have optional `os` and `arch` fields. Roots are an array of name and requirement pairs. `search_limit` bounds candidate attempts and defaults to 10,000.

```json
{"command":"resolve","registry":{"packages":{"app":[{"version":"1.0.0","dependencies":[{"name":"lib","requirement":"^1"}] }],"lib":[{"version":"1.2.0"}]}},"roots":[{"name":"app","requirement":"*"}],"platform":{"os":"linux","arch":"x86_64"}}
```

`inspect_conflict` accepts an error object returned by `resolve` and echoes its structured diagnostic. `compare` accepts `left` and `right` lockfile objects and returns fingerprint equality. Versions are selected highest-first with deterministic package-name tie-breaking. Returned lockfiles are sorted by package name and fingerprinted from canonical compact JSON over format version, platform, and packages, excluding the fingerprint itself.

Run with `cargo run --release` and pipe JSONL commands to stdin. Validate with `cargo test` and `cargo clippy --all-targets -- -D warnings`.
