# Reproducible Build Attestor

`repro-build-attestor` compiles build metadata and file inventories into a deterministic SHA-256 claim. It compares claims locally and can attach an Ed25519 signature made with a local seed; no signing service is required.

## Manifest format

The input to `create` is a JSON manifest spec. File inventories are populated from the supplied source and artifact roots. Metadata keys are sorted during normalization, and file and dependency records are sorted by path or dependency ID.

```json
{
  "schema_version": 1,
  "name": "example",
  "environment_allowlist": ["LANG", "SOURCE_DATE_EPOCH"],
  "environment": {"LANG": "C.UTF-8", "SOURCE_DATE_EPOCH": "0"},
  "toolchain": {"rustc": "1.80.0", "target": "x86_64-unknown-linux-gnu"},
  "dependencies": [
    {
      "id": "serde@1.0.0",
      "name": "serde",
      "version": "1.0.0",
      "source": "registry+https://example.invalid/index",
      "checksum": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "dependencies": []
    }
  ],
  "build_inputs": {"profile": "release", "timestamp": "2025-01-01T00:00:00Z"},
  "volatile_fields": ["/build_inputs/timestamp"]
}
```

`source_files` and `artifacts` are arrays of `{ "path", "sha256", "size" }`. Paths are normalized relative paths, and digests are lowercase SHA-256. Dependencies have stable IDs and `dependencies` lists IDs they depend on; dangling or repeated graph edges are rejected. Environment values can only be recorded for names in the sorted `environment_allowlist`.

Volatile fields use JSON Pointer syntax and may target values under `environment`, `toolchain`, or `build_inputs`. The compiler removes those paths before hashing and records the configured paths in `omitted_fields`. Source files, dependencies, and produced artifacts cannot be omitted. The full manifest remains visible in the attestation, so reviewers can see the excluded values and policy.

## CLI

Create an attestation by scanning source and output trees:

```sh
cargo run -- create --spec manifest.json --source-root ./src --artifact-root ./dist --output attestation.json
```

Allowlist selected process variables explicitly, or supply fixed values for a controlled build:

```sh
cargo run -- create --spec manifest.json --source-root ./src --artifact-root ./dist \
  --env SOURCE_DATE_EPOCH --env-value LANG=C.UTF-8 --toolchain rustc=1.80.0
```

For local signing, place a 32-byte private seed as 64 hexadecimal characters in a file and restrict that file's permissions. Then:

```sh
cargo run -- sign attestation.json --key ./attestor-seed.hex --output signed.json
cargo run -- verify signed.json
cargo run -- compare signed.json other-build.json
cargo run -- export signed.json > compact-attestation.json
```

`verify` checks both the canonical manifest digest and Ed25519 signature and exits unsuccessfully for missing, malformed, or invalid signatures. The public key travels with the signature; key identity and trust are established out of band. `export` emits compact JSON by default and accepts `--pretty` for indented output.

Comparisons classify unchanged outputs and normalized inputs as `byte_identical`; unchanged outputs with a descriptive name change as `metadata_only`; changed dependencies or allowlisted environment as `dependency_divergence` or `environment_divergence`; other recorded input changes as `section_divergence`; and output changes with identical recorded inputs as `unexplained_build_difference`. The report includes changed sections and paths/IDs.

Run the focused fixture workflow and lint checks with:

```sh
cargo test --manifest-path projects/repro-build-attestor/Cargo.toml
cargo clippy --manifest-path projects/repro-build-attestor/Cargo.toml --all-targets -- -D warnings
```
