# Seccomp Policy Compiler

A bounded JSON policy compiler and static coverage reporter. It emits deterministic classic BPF instructions for x86_64 and aarch64 without installing a filter. The recognized syscall table is intentionally explicit and limited to common Linux syscalls. Predicate comparisons use the low 32 bits of the selected 64-bit seccomp argument, which covers syscall flags and most integer arguments.

Run `cargo run --offline --manifest-path Cargo.toml -- fixtures/allow.json` from this directory. Policies contain `architecture`, `default_action`, and ordered `rules`; each rule has a syscall, action, and optional `args` predicates (`eq`, `ne`, `ge`, `le`, `masked_eq`). Predicates on one rule are combined with logical AND. Supported actions are `allow`, `errno`, `kill`, `log`, and `trace`.

Run `cargo test --offline` and `cargo clippy --all-targets --offline -- -D warnings` to verify the crate.
