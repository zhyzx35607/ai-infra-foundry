# Linux Syscall Policy Coverage Analyzer

Evaluate observed syscall names against a bounded JSON policy using an explicit Linux architecture. Rule argument predicates support `eq`, `ne`, and `masked_eq` over syscall arguments 0 through 5. A rule with predicates cannot establish complete syscall coverage because its predicate may fail for some observed calls. The analyzer reports those rules for review.

```sh
cargo run --manifest-path projects/syscall-policy-analyzer/Cargo.toml -- analyze projects/syscall-policy-analyzer/fixtures/mixed-policy.json
cargo test --manifest-path projects/syscall-policy-analyzer/Cargo.toml --offline
```

Input is limited to 1 MiB, 4096 observed syscall entries, 4096 rules, and six predicates per rule. Architecture tables cover common Linux syscalls and their stable numbers for x86_64, AArch64, and i386. Unknown names remain visible as uncovered decisions. Output is JSON with per-syscall decisions, diagnostics, and coverage counts.
