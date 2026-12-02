# Cargo Feature Auditor

Offline bounded Cargo manifest analyzer that computes feature activation through local path dependencies and prints deterministic JSON activation reports. It recognizes package features, optional dependencies, default features, dependency feature forwarding, dependency kinds, and target-scoped dependency declarations. Registry dependencies are represented in the manifest but are not fetched or resolved.

```sh
cargo run --manifest-path projects/cargo-feature-auditor/Cargo.toml --offline -- \
  --manifest-path projects/cargo-feature-auditor/fixtures/Cargo.toml \
  --target x86_64-unknown-linux-gnu --features app
```

Pass `--compare-features app,serde` to compare a base feature selection with an alternate selection. For workspace manifests, pass `--member path/to/member` to select a member; without it, the first existing member is used. Target-specific dependencies support literal target triples and common `cfg` predicates (`all`, `any`, `not`, architecture, OS, vendor, environment, and Unix/Windows family). The analyzer reads at most 512 manifests, each up to 2 MiB.
