# seccomp-profile-compiler

Offline compiler for a small versioned JSON seccomp policy. It emits a normalized policy and classic BPF instruction plan; it never installs filters or needs kernel privileges.

Supported architectures are `x86_64`, `aarch64`, `x86`, and `riscv64`. The explicit syscall-name tables are deliberately finite: unknown names are errors. Rules support `eq`, `ne`, and `masked_eq` predicates on any of six 64-bit syscall arguments. Default actions and per-rule actions are `allow`, `kill`, `trap`, or `errno` with a numeric `code`.

Example:

```json
{
  "version": 1,
  "architecture": "x86_64",
  "default_action": {"action":"errno", "code":1},
  "rules": [
    {"syscall":"write", "action":{"action":"allow"}, "args":[{"op":"eq", "arg":0, "value":1}]}
  ]
}
```

Run `cargo run --manifest-path projects/seccomp-profile-compiler/Cargo.toml -- policy.json`, or omit the path to read JSON from stdin. The report includes syscall numbers, instruction count, normalized policy, and each BPF instruction's `code`, `jt`, `jf`, and `k` fields.
