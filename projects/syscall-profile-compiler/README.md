# Syscall Profile Compiler

Consumes normalized JSONL events (`{"arch":"x86_64","syscall":"read","args":[0,4096]}`), aggregates observed syscalls and argument values, and emits a deterministic profile or classic seccomp-BPF instruction plan. Supported architecture identifiers are `x86_64`/`amd64` and `aarch64`/`arm64`; syscall names are resolved against architecture-specific tables. Malformed JSON lines and unknown architecture/syscall names are retained as diagnostics.

Argument predicates are evidence only: an exact equality candidate is reported when a value stayed constant for at least 20 observations. It is never injected into the BPF plan because a trace alone cannot prove that unobserved argument values are unnecessary. The plan allows observed syscall numbers and returns `ERRNO(1)` for everything else; its architecture check and forward jumps are validated before output. This output is an auditable instruction plan, not a kernel-loaded filter.

```sh
cargo run --offline --manifest-path projects/syscall-profile-compiler/Cargo.toml -- profile projects/syscall-profile-compiler/fixtures/trace.jsonl
cargo run --offline --manifest-path projects/syscall-profile-compiler/Cargo.toml -- compile projects/syscall-profile-compiler/fixtures/trace.jsonl --arch x86_64
cargo run --offline --manifest-path projects/syscall-profile-compiler/Cargo.toml -- compare left.jsonl right.jsonl
```

Defaults cap input at 16 MiB, events at 100,000, and instructions at 4,096. CLI flags can lower these limits; exceeding them fails with a diagnostic.
