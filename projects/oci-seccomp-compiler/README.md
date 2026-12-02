# OCI seccomp policy compiler

This crate compiles a strict JSON syscall policy to an OCI Linux seccomp profile. Unknown fields, invalid actions and predicates, unknown groups, and syscalls unavailable on any selected architecture are errors; compilation emits no profile on any error.

```json
{
  "default_action": "errno",
  "default_errno": 1,
  "architectures": ["x86_64", "aarch64"],
  "rules": [
    {"groups": ["basic_io"], "action": "allow"},
    {"names": ["clone"], "action": "allow", "args": [
      {"index": 0, "op": "masked_equal", "value": 256, "value_two": 256}
    ]}
  ]
}
```

Actions are `allow`, `errno`, `kill`, `kill_process`, `kill_thread`, `trap`, `log`, and `trace`. Predicates use operators `not_equal`, `less_than`, `less_equal`, `equal_to`, `greater_equal`, `greater_than`, and `masked_equal`. Argument indices are limited to 0 through 5; only `masked_equal` accepts `value_two`. Architecture resolution and the supported syscall groups are in `src/syscalls.rs`.

```sh
cargo test --manifest-path projects/oci-seccomp-compiler/Cargo.toml --offline
cargo clippy --manifest-path projects/oci-seccomp-compiler/Cargo.toml --offline -- -D warnings
cargo run --manifest-path projects/oci-seccomp-compiler/Cargo.toml -- compile policy.json
cargo run --manifest-path projects/oci-seccomp-compiler/Cargo.toml -- check policy.json
cargo run --manifest-path projects/oci-seccomp-compiler/Cargo.toml -- compile policy.json | cargo run --manifest-path projects/oci-seccomp-compiler/Cargo.toml -- inspect -
```

`compile` writes canonical, pretty JSON. `check` validates a policy without writing a profile. Both report policy-gap warnings to stderr. `inspect` validates an OCI profile and prints a semantic summary with architecture, allow/deny, and argument-filter counts. Review warnings before launching workloads.
