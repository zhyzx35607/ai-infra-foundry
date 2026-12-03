# Consensus State Explorer

A deterministic, bounded breadth-first model checker for small distributed protocols. Models declare finite node variables, guarded transitions, point-to-point messages, and safety invariants in JSON. The explorer checks every reachable state up to the configured bounds and returns a shortest counterexample trace when it finds an invariant violation.

```sh
cargo run --manifest-path projects/consensus-state-explorer/Cargo.toml -- explore projects/consensus-state-explorer/fixtures/faulty.json --max-states 2000 --max-depth 8
cargo run --manifest-path projects/consensus-state-explorer/Cargo.toml -- explore projects/consensus-state-explorer/fixtures/safe.json
```

Each node declares finite string domains for its variables. `initial` supplies one value for every declared variable. A transition is enabled when all of its `when` conditions match that node's state. It applies `set` and can either send one message or receive one message kind. Receive transitions only consume the head of the ordered message queue. With reordering enabled, the scheduler can swap adjacent messages before delivery. Message loss removes a selected queued message, and duplication appends a copy, subject to `max_messages`. A crashed node has no protocol transitions until it restarts; its state and queued messages are retained.

The optional `faults` object controls each schedule action. All four fault types are enabled by default; set individual fields to `false` to disable them:

```json
"faults": {
  "loss": true,
  "duplication": true,
  "reordering": true,
  "crash_restart": true
}
```

An `all_equal` invariant fails when two non-ignored values differ; `ignore_value` is useful for an undecided sentinel. Predicate invariants describe bad states: each `when` condition must match at least one node, or every node when `all_nodes` is `true`. For `all_nodes`, each condition's variable and value must be valid on every node.

Counterexamples include the failed invariant, the affected node IDs, the failure depth, and each replay step with the resulting full state. `deliver`, `lose`, `duplicate`, and `reorder` steps include the message and queue index involved. The model's node array maps message endpoint indices to node IDs. BFS uses structural equality after hashing to prune repeated states; successor order follows node and transition declaration order for reproducible traces.

`max_states` includes the initial state and must be positive. `max_depth` counts schedule transitions. A report with `truncated: true` reached a bound before exhausting all unique reachable states, so a no-counterexample result is inconclusive and any reported trace is shortest only among retained states. With `truncated: false`, the search is complete: a reported trace is minimal, and no reported counterexample means the finite model contains no violation.
