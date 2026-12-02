# OCI platform resolver

An offline Rust library and CLI for validating OCI image indexes and selecting a platform-specific image manifest. It uses no network access.

```sh
cargo run --offline --manifest-path projects/oci-platform-resolver/Cargo.toml -- resolve index.json --os linux --architecture arm64 --variant v8
```

Input can be a path or `-` for stdin. The default variant policy requires an exact variant match. `allow-unspecified` permits a descriptor without a variant as a fallback. `ignore` ignores variants. Multiple eligible descriptors are reported as ambiguous and no descriptor is selected. Descriptors without platform metadata are rejected unless `--allow-unspecified-platform` is set.

The resolver validates index schema version, supported index and image-manifest media types, descriptor media types, digest syntax, nonnegative size, platform fields, duplicate platform tuples, string limits, descriptor count, and document byte size. `validate-manifest` checks the schema version and config/layer descriptors in an image manifest.

```sh
cargo test --manifest-path projects/oci-platform-resolver/Cargo.toml --offline
cargo clippy --manifest-path projects/oci-platform-resolver/Cargo.toml --all-targets --offline -- -D warnings
```
