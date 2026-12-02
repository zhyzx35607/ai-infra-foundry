# prompt-prefix-automaton

A standalone generic radix tree for mutable token-sequence workloads. Compressed edge labels split at their shared prefix during insertion and merge after deletion when an intermediate node becomes unary. Ordered child maps make traversal and serialized replay deterministic. Exact sequences can be duplicated, with insertion and removal maintaining multiplicity.

The library provides incremental insert, remove, longest stored-sequence prefix lookup, descendant enumeration, and structural statistics. Storage estimates count token payload plus a fixed three-word node estimate and are intended for relative comparisons, not allocator measurements. Replay also maintains an ordinary trie as a reference and checks each lookup and descendant query against it.

Each JSONL workload line is one operation, for example:

```json
{"op":"insert","id":"prompt-a","tokens":[11,12,13]}
{"op":"lookup","tokens":[11,12,13,99]}
{"op":"descendants","prefix":[11,12]}
{"op":"remove","id":"prompt-a"}
```

```sh
cargo test --manifest-path projects/prompt-prefix-automaton/Cargo.toml
cargo clippy --manifest-path projects/prompt-prefix-automaton/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/prompt-prefix-automaton/Cargo.toml -- --workload workload.jsonl
```
