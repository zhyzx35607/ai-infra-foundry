# Consensus State Explorer

A deterministic, bounded breadth-first model checker for small distributed protocols. A JSON model declares finite node variables, initial values, guarded state assignments, optional sends or receives, invariants, and a message-count bound. The explorer considers each enabled node transition, crash/restart, loss, duplication, and any matching message receive; message queues are ordered, so distinct delivery orders are explored.

```sh
cargo run --manifest-path projects/consensus-state-explorer/Cargo.toml -- explore projects/consensus-state-explorer/fixtures/faulty.json --max-states 2000 --max-depth 8
cargo run --manifest-path projects/consensus-state-explorer/Cargo.toml -- explore projects/consensus-state-explorer/fixtures/safe.json
```

Reports are JSON. A counterexample includes the failed invariant, BFS depth, and each action with the resulting state, making it replayable. `all_equal: "decision"` checks that all nodes have the same value for that variable; use `ignore_value` for an undecided sentinel. Predicate invariants list `when` conditions and are violated when all listed conditions hold; `all_nodes: true` requires each condition on each node, otherwise each condition must hold on at least one node. Reaching either bound sets `truncated`; absence of a counterexample is a safety result only when `truncated` is false. State identity includes node variables, crash flags, and ordered messages.
