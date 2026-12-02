# MoE Token Dispatch Planner

A deterministic, CPU-only planner for expert-parallel token routing. It consumes a bounded trace of tokens with source ranks and expert preference order, applies top-k routing and per-expert capacity, and reports drops, reroutes, padding, utilization, per-rank communication, and estimated all-to-all traffic.

Input is JSON matching this shape:

```json
{
  "tokens": [
    {"source_rank": 0, "expert_order": [0, 1, 2]},
    {"source_rank": 1, "expert_order": [1, 0, 2]}
  ],
  "experts": 3,
  "ranks": 2,
  "top_k": 1,
  "capacity_factor": 1.0,
  "hidden_size_bytes": 4096,
  "expert_ranks": [0, 1, 0],
  "overflow_policy": "drop"
}
```

Every token's `expert_order` is a ranked list of distinct expert IDs. Its first `top_k` entries are requested; remaining entries are fallback candidates for `reroute`. Capacity is computed from the trace's requested assignment count and is uniform per expert. `drop` rejects assignments that exceed capacity, `reroute` tries preference-ordered alternatives with capacity then drops, and `overflow` accepts assignments over capacity. Remote accepted assignments transfer one hidden-state payload in each direction; same-rank assignments do not use the fabric. The planner estimates payload bytes and does not model protocol framing, combine traffic, or topology contention.

Run with `cargo run --offline --manifest-path projects/moe-token-dispatch-planner/Cargo.toml -- --input trace.json`. JSON may also be piped on stdin. Input is capped at 16 MiB and the core validates token, expert, rank, and preference bounds before simulation.

Generate reproducible synthetic traces and compare scenarios:

```sh
cargo run --offline --manifest-path projects/moe-token-dispatch-planner/Cargo.toml -- \
  --generate --tokens 1000 --experts 8 --ranks 4 --top-k 2 --seed 42 \
  --policy reroute --capacity-factors 0.75,1,1.25 \
  --placements identity,reverse,clustered
```

The compact JSON output lists scenarios in stable placement/factor order and a `ranking` array ordered by fewest dropped assignments, then lowest communication bytes, then stable scenario keys. Supported placements are identity (experts round-robin across ranks), reverse, and clustered. Run `cargo test --offline --manifest-path projects/moe-token-dispatch-planner/Cargo.toml` and `cargo clippy --offline --manifest-path projects/moe-token-dispatch-planner/Cargo.toml --all-targets -- -D warnings` for verification.
