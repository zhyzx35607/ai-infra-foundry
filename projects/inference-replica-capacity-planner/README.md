# Inference Replica Capacity Planner

A deterministic Rust CLI for planning inference traffic across replicas and measuring capacity after failure-domain loss. It generates a seeded request trace, including per-request prompt and output token samples, then greedily assigns requests to feasible replicas. Interval boundaries are duration-aware, so the final interval is shortened when the configured duration is not an exact multiple of the interval size.

## Workload and constraints

The JSON input defines a seed, total duration, interval size, arrival rate, prompt and output token distributions, replica capacities, and planning constraints. Token distributions can be fixed or inclusive uniform ranges. The seed fixes arrival and token sampling, so repeated runs with the same input produce identical traces and placements.

Each replica provides a failure-domain name, request throughput, prefill and decode token throughput, memory capacity, fixed memory use, KV memory per live token, and base latency. The planner considers requests in deterministic trace order. For each request it checks projected request, prefill, and decode utilization against the configured maximum; the per-request latency estimate (base latency plus prompt and output token service time) against the latency limit; and memory including reservations for live request contexts. A context reservation remains in use until that request's estimated completion. The deterministic greedy selection uses projected replica load and stable replica identifiers for tie-breaking. Latency is a service-time estimate; the planner does not simulate queueing-tail latency.

Requests that exceed token limits or cannot fit any active replica are left unserved with explicit rejection explanations. Per-interval reports include assigned requests and tokens, utilization, estimated latency, memory, replica feasibility, unmet demand, and request and token conservation. Scenario summaries include offered, served, and unmet requests and tokens, saturated replicas, feasibility, and worst-interval spare request, prefill-token, and decode-token throughput. Per-replica reports also show memory headroom.

## Failure analysis

The planner emits a baseline plan and reruns the same seeded trace once for each failure domain, with all replicas in that domain removed. This makes scenario comparisons use identical demand. Each failure report quantifies unmet demand, saturation, feasibility, and worst-interval spare throughput after the loss.

## Run

Pass a workload JSON path, followed optionally by an output path. With no output path, the report is printed to stdout:

```sh
cargo run --offline --manifest-path projects/inference-replica-capacity-planner/Cargo.toml -- projects/inference-replica-capacity-planner/examples/baseline.json
cargo run --offline --manifest-path projects/inference-replica-capacity-planner/Cargo.toml -- projects/inference-replica-capacity-planner/examples/baseline.json report.json
```

## Verify

Run the behavioral tests and strict Clippy checks offline:

```sh
cargo test --manifest-path projects/inference-replica-capacity-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/inference-replica-capacity-planner/Cargo.toml --offline --all-targets -- -D warnings
```
