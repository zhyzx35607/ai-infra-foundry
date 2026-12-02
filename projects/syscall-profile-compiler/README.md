# Linux syscall profile compiler

An offline Rust compiler for ordered syscall allow/deny policies and JSONL traces. Policy version 1 supports a default action and ordered per-syscall rules using up to six `u64` arguments. Predicates are `eq`, `masked_eq`, and inclusive `range`. Evaluation is first-match. When no rule matches, a default deny produces an `unmatched` result and a default allow produces an explained default allow.

The minimizer canonicalizes predicate and provenance ordering, removes duplicate predicates, and removes a rule only when an earlier same-action rule provably covers its complete predicate region. This preserves ordered first-match decisions exactly. It does not merge regions or reorder rules. Every output rule retains its source provenance.

```sh
cargo test --offline --manifest-path Cargo.toml
cargo clippy --offline --manifest-path Cargo.toml -- -D warnings
cargo run --offline --manifest-path Cargo.toml -- --policy fixtures/policy.json --trace fixtures/trace.jsonl --replay
```

Policy JSON example:

```json
{"version":1,"default":"deny","rules":[{"syscall":"openat","action":"allow","predicates":[{"op":"masked_eq","arg":2,"mask":3,"value":1}],"provenance":["rule:readonly"]}]}
```

Each trace line has the form `{"syscall":"openat","args":[-100,0,1]}`; arguments are unsigned 64-bit values. Input is bounded to 4 MiB for a policy, 10,000 rules, 64 KiB per trace record, and 100,000 trace records. `--replay` checks input policy decisions against minimized-policy decisions for every trace record before emitting the result.
