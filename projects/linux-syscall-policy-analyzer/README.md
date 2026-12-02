# Linux syscall policy analyzer

An offline Rust CLI that compares a versioned allow/deny policy against a numeric syscall trace and explicitly supplied syscall tables. It does not run or trace workloads. Syscall numbers are always interpreted in their declared architecture; it never assumes that equal numbers name equal calls across architectures.

```sh
cargo run --offline -- --policy fixtures/policy.json --trace fixtures/trace.json --tables fixtures/syscall-tables.json
```

Input documents use `schema_version: 1`. Policy has `architectures`, each with an `architecture` identifier and numeric `allowed` and `denied` arrays. Trace has one architecture and a `syscalls` number array. Tables map architecture identifiers to number/name objects. Inputs are bounded to 4 MiB each, traces to one million entries, 64 architectures, and 100,000 table entries per architecture. Unknown table numbers appear in `unknown_policy_numbers` and `unknown_observed_numbers`; they are never silently dropped. Output is deterministic JSON with architecture names sorted by the input's declared policy order, and numeric findings sorted ascending. `covered_count` counts observed, known, allowed numbers. `policy_allowed_count` and `observed_count` are unique numeric counts.

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
