# Build Provenance Capsule

`build-provenance-capsule` creates deterministic, bounded capsules containing a versioned JSON manifest and a tar archive of explicitly listed source and output files. Dependencies are recorded as name, version, and caller-supplied SHA-256 identity. Build parameters and environment are string maps.

The v1 manifest is canonical JSON emitted from sorted file and dependency records and ordered maps. File data are stored in deterministic GNU tar entries with normalized ownership, permissions, and timestamps. The capsule framing is `BPCAP001`, an unsigned 64-bit manifest length, manifest bytes, an unsigned 64-bit archive length, archive bytes, and a SHA-256 trailer over all preceding capsule bytes.

Creation requires source and output roots plus a JSON file list (`{"source":["src/main.rs"],"outputs":["app"]}`). Optional JSON files supply parameter and environment string maps, then dependency records (`[{"name":"lib","version":"1.2","digest":"<64 hex chars>"}]`). Run `cargo run --manifest-path projects/build-provenance-capsule/Cargo.toml -- create SOURCE_ROOT OUTPUT_ROOT FILE_LIST OUTPUT.capsule [PARAMETERS_JSON] [ENVIRONMENT_JSON] [DEPENDENCIES_JSON]` or `... -- verify OUTPUT.capsule`.

Verification is offline and checks the frame checksum, schema, archive paths and types, declared file set, sizes, and hashes. Diagnostics are stable JSON objects with codes and optional paths. A successful check establishes only cryptographic consistency of the capsule contents. The manifest's build parameters, environment, dependency identities, and assertion that particular outputs came from those inputs remain untrusted declarations; proving those claims requires a trusted build attestation and trust policy.
