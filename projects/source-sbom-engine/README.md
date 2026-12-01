# source-sbom-engine

Offline lockfile inventory and license policy CLI. It scans `Cargo.lock` and npm v7+ `package-lock.json` files, ignoring common generated/dependency directories. Inputs are bounded to 16 MiB each. Output is deterministic CycloneDX 1.5 JSON with source file names, parser diagnostics, normalized component licenses, and resolved dependency references.

Run from this directory with `cargo run -- ../repository --policy policy.json` or `cargo run -- . --output sbom.json`. A policy JSON has `allow` and `deny` SPDX expression arrays plus `unknown` (`allow` or `deny`, default `deny`). Exit status is 2 when any package is denied, 1 on scan/configuration errors, and 0 otherwise.
