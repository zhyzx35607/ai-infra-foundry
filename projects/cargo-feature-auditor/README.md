# Cargo Feature Auditor

Offline bounded Cargo manifest analyzer that computes feature activation through local path dependencies and prints deterministic JSON activation reports. It recognizes package features, optional dependencies, default features, dependency feature forwarding, dependency kinds, and target-scoped dependency declarations. Registry dependencies are represented in the manifest but are not fetched or resolved.

```sh
cargo run --manifest-path projects/cargo-feature-auditor/Cargo.toml --offline -- \
  --manifest-path projects/cargo-feature-auditor/fixtures/Cargo.toml \
  --target x86_64-unknown-linux-gnu --features app
```

Pass `--compare-features app,serde` to compare a base feature selection with an alternate selection. Workspace manifests select the first existing member manifest. The analyzer reads at most 512 manifests, each up to 2 MiB.
