# Speculative Tree Budget Planner

A standalone Rust CLI that searches complete draft trees for speculative decoding. It reports the estimated verification work, expected accepted-token yield, KV-cache footprint, latency components, feasible configurations, and the latency/yield Pareto frontier. It also reruns the search across draft-accuracy and verifier-throughput sensitivity points.

## Build and verify

Run these commands from this directory. Cargo uses the local crate cache with `--offline`.

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
cargo build --offline --release
```

## Plan one workload

Pass a JSON file path or `-` to read standard input.

```sh
cargo run --offline -- plan examples/plan.json
```

The input has one workload and one hardware-cost model.

```json
{
  "workload": {
    "max_depth": 4,
    "max_branching": 3,
    "draft_accuracy": 0.72,
    "context_tokens": 2048,
    "kv_bytes_per_token": 65536
  },
  "hardware": {
    "memory_limit_bytes": 268435456,
    "draft_tokens_per_second": 12000.0,
    "verifier_tokens_per_second": 8000.0,
    "memory_bandwidth_bytes_per_second": 900000000000.0,
    "draft_launch_latency_ms": 0.15,
    "verifier_launch_latency_ms": 0.35
  }
}
```

The JSON output is deterministic for a given input. Candidate results include feasibility, estimated resource use, latency components, expected accepted tokens per cycle, expected output tokens per cycle, output tokens per second, and speedup against a one-token verifier baseline. Expected output yield adds one target-model correction or bonus token to accepted draft tokens. The selected plan maximizes expected output tokens per second among feasible configurations.

The hand-calculable `examples/small-tree.json` workload checks depth 2 and branching 2. Its tree has 6 nodes, 1.3125 expected accepted draft tokens, 100 KV bytes, 340 verifier-read bytes, and 15 ms estimated cycle latency.

The bounded grid contains `max_depth × max_branching` candidates and is capped at 20,000 configurations and 2,000,000 cumulative depth-level calculations. The report includes every candidate, a latency/yield Pareto frontier, and re-optimized sensitivity points. Accuracy is swept at the input value and ±0.1/±0.2, clipped to `[0, 1]`. Verifier throughput is swept at 0.5×, 0.75×, 1×, 1.25×, and 1.5×.

## Compare resource budgets

A comparison input shares one workload across named hardware budgets. Each budget provides the full hardware-cost object, which lets comparisons vary memory, bandwidth, throughput, or launch costs.

```sh
cargo run --offline -- compare examples/compare.json
```

The report contains a plan for each budget and summarizes selected configurations and output-rate changes relative to the first budget. It reports an empty selection when a budget cannot fit even the smallest candidate.

## Cost model

For depth `d` and branching `b`, the complete tree contains `N = Σ(i=1..d) b^i` draft nodes. With per-token match probability `p`, the chance that at least one sibling matches is `q = 1 - (1 - p)^b`. Expected accepted draft tokens per verification cycle are `Σ(i=1..d) q^i`.

KV memory includes the context and every speculative node, multiplied by bytes per token. Estimated verifier reads sum `b^i × (context_tokens + i) × kv_bytes_per_token` across levels. Draft latency is one draft launch per tree level plus node work divided by draft throughput. Verifier latency is one verifier launch plus the larger of estimated compute time and memory-transfer time. The planner checks integer arithmetic and excludes configurations whose estimates overflow or whose KV footprint exceeds the memory budget.

The model assumes independent sibling matches and constant draft accuracy at every depth. It assumes the verifier can select any matching sibling. Throughput is an aggregate roofline estimate using the compute/bandwidth maximum. KV traffic counts prompt and ancestor-path reads without cache reuse. It charges one draft launch per level and one verifier launch per tree.

## CLI

```text
speculative-tree-budget-planner plan [input.json|-]
speculative-tree-budget-planner compare [input.json|-]
```

With no path, the command reads standard input. Diagnostics go to standard error and invalid input or an unusable command exits with status 2.
