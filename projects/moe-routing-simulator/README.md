# Mixture-of-Experts Routing Simulator

Deterministic, weight-free simulator for top-k token routing with bounded expert capacity. Input may be a JSON object on stdin or `--input FILE`:

```json
{"experts":2,"top_k":1,"capacity_factor":1.0,"scores":[[0.8,0.2],[0.3,0.7]]}
```

Score rows must contain one finite score per expert. The bounded format accepts up to 100,000 tokens and 4,096 experts. Ties favor the lower expert index. Capacity is `ceil(tokens * top_k / experts * capacity_factor)` per expert. `drop` discards full expert assignments, `reroute` tries the best-ranked expert outside the original top-k with free capacity then drops if none is available, and `overflow` accepts assignments beyond capacity. Reports include requested and accepted assignments, dropped/rerouted/overflow counts, token retention, per-expert utilization, maximum-to-mean load imbalance, and estimated dispatch traffic (8 bytes per accepted assignment).

Run `cargo run --manifest-path projects/moe-routing-simulator/Cargo.toml -- --generate --tokens 1000 --experts 8 --top-k 2 --capacity-factor 1 --seed 42 --policy reroute`. For JSONL workload input, each nonempty line is an independent workload; the CLI emits one JSON report per line. Alternatively use a JSON object on stdin for a single workload. Policies can be compared by repeating `--policy drop --policy reroute --policy overflow`.
