# Linux syscall compatibility analyzer

The analyzer compares declared application syscall requirements with each target's architecture-specific syscall ABI, kernel profile, and seccomp allowlist. It performs static compatibility analysis and does not execute or simulate a sandbox.

The embedded catalog is identified as `linux-syscalls-6.8`. It includes common calls for x86_64, AArch64, and 32-bit x86 with per-architecture numbers. `amd64`, `arm64`, `i386`, and `i686` are architecture aliases. `fstatat` and `fstatat64` resolve to `newfstatat`, and `umount` resolves to `umount2`. Unknown calls and ABI gaps receive explicit findings.

## Input

```json
{
  "application": "worker",
  "requirements": ["read", "openat2"],
  "targets": [{
    "name": "linux-amd64",
    "architecture": "x86_64",
    "kernel_profile": "linux-6.8",
    "rules": ["read", "openat2"]
  }],
  "severity": {
    "missing": "error",
    "unknown": "warning",
    "overbroad": "warning",
    "drift": "warning",
    "unreachable": "info"
  }
}
```

Each rule can be a syscall name or an architecture-specific syscall number. Detailed rules may use `{"syscall":"read","action":"allow"}`. A `*` or `all` rule is reported as wildcard exposure. Severity values are emitted as configured, with the defaults shown above.

## Findings

- `SC_MISSING_REQUIRED` — required call absent from allowlist.
- `SC_ARCH_UNAVAILABLE` — requirement has no entry in the target ABI.
- `SC_PROFILE_DRIFT` — requirement is newer than the target profile or profile predates catalog baseline.
- `SC_UNREACHABLE_RULE` — allowed call is not declared as a requirement.
- `SC_WILDCARD_ALLOW` — wildcard allow rule exposes all calls.
- `SC_OVERBROAD_ALLOW` — high-impact syscall such as `ptrace` or `mount` is explicitly allowed.
- `SC_UNKNOWN_REQUIRED`, `SC_UNKNOWN_RULE` — call cannot be resolved in the catalog.

## Run

```sh
cargo run --manifest-path projects/syscall-compat-analyzer/Cargo.toml -- projects/syscall-compat-analyzer/fixtures/mixed-targets.json
cargo run --manifest-path projects/syscall-compat-analyzer/Cargo.toml -- projects/syscall-compat-analyzer/fixtures/mixed-targets.json --format json
cargo test --manifest-path projects/syscall-compat-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/syscall-compat-analyzer/Cargo.toml --offline --all-targets -- -D warnings
```
