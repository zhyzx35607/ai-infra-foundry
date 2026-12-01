# Model Dependency Lock

A local-only, deterministic resolver for model artifact manifests. Registry files are explicit JSON inputs; the tool performs no network access.

Manifest and registry schema version 1 are demonstrated in `fixtures/`. Version constraints accept exact versions, `^`, `~`, and comma-separated comparison clauses (`>=`, `>`, `<=`, `<`). For a requirement the highest satisfying semantic version is selected. Enabled optional features include their requirements; omitted or false features skip them. Conflicts name the requested identity, constraint, and available versions.

```sh
cargo run --offline -- resolve fixtures/manifest.json fixtures/registry-a.json fixtures/registry-b.json --out model.lock
cargo run --offline -- inspect model.lock
cargo run --offline -- verify model.lock fixtures/registry-a.json fixtures/registry-b.json
cargo test --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
```

Lockfiles use canonical pretty JSON with artifacts sorted by identity and a trailing newline. Verification rejects unsupported schema versions, duplicate identities, and artifacts whose exact identity, kind, version, and digest are absent from the provided registries. Digests are opaque content identifiers (normally `sha256:<hex>`); content hashing belongs to the registry ingestion step, and resolution never invents or fetches them.
