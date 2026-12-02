# Linux syscall profile minimizer

A deterministic static planner that combines a workload capability declaration, explicit required syscalls, and observed JSONL syscall counts. Capability and explicit requirements are retained; observed calls are retained with `observed_trace` provenance, and calls with no declared reason appear in `unexplained_allowances` for policy review. Unsupported capability mappings and required calls are surfaced as unresolved requirements. Trace records must name both architecture and syscall; unsupported architectures, syscalls, malformed JSON, mixed architectures, excessive records, and oversized lines fail explicitly.

Supported architectures are `x86_64` and `aarch64`. The syscall catalog is intentionally explicit and architecture-qualified. Capability names are `filesystem_read`, `filesystem_write`, `network_client`, `network_server`, `process_spawn`, `threads`, `clock`, `random`, and `signals`.

```sh
cargo test --offline --manifest-path Cargo.toml
cargo clippy --offline --manifest-path Cargo.toml -- -D warnings
cargo run --offline --manifest-path Cargo.toml -- --capabilities fixtures/capabilities.json --trace fixtures/trace.jsonl
```

Capability JSON schema: `{"architecture":"x86_64","capabilities":["filesystem_read"],"required":["getpid"]}`. Each trace JSONL record is `{"architecture":"x86_64","syscall":"read","count":12}`; omitted or zero count means one observed invocation. Output arrays and ordering are canonical. Reduction is measured against the supported catalog for the selected architecture.
