# CPU MoE Dispatch

`cpu-moe-dispatch` is a self-contained CPU reference slice for sparse top-k
mixture-of-experts inference. It selects routes deterministically, applies an
explicit per-expert capacity and overflow policy, packs accepted token routes
into contiguous expert segments, executes small expert MLPs, and combines
weighted outputs back into their original token positions.

## Routing behavior

For `T` tokens, `E` experts, requested `top_k = K`, and a finite non-negative
capacity factor `f`, each expert has capacity
`ceil(f * T * K / E)`. Top-k ties prefer the lower expert index. Accepted
routes are packed expert-major, with token order and then preference rank kept
stable within each expert. Each token's surviving routes receive a stable
softmax over their logits, renormalized after capacity handling.

`RoutingConfig::overflow_policy` selects one of four behaviors:

- `DropByTokenOrder` admits each expert's candidates in token order, then
  top-k-rank order, up to capacity. Remaining candidates are rejected.
- `KeepHighestWeight` keeps each expert's highest original per-token top-k
  softmax weights up to capacity. Equal weights prefer lower token index, then
  lower top-k rank. Surviving weights are then renormalized.
- `RerouteToNextBest` processes tokens in order and scans each token's full
  expert ranking until it has up to `top_k` routes to experts with remaining
  capacity. A full expert among the original top-k is recorded as rejected;
  an accepted fallback route keeps its full-ranking position as its rank.
- `Error` returns `CapacityExceeded` if any expert would exceed capacity; the
  reported expert is the lowest-index overflowing expert.

If capacity handling leaves a token with no accepted routes, its combined
output is a zero vector. Empty expert segments execute no routes. Routing
metadata remains sparse: prefix offsets and inverse route indices describe the
packed buffers without a dense token-by-expert matrix.

Run the verifier and benchmark from this directory:

```sh
cargo run --release -- verify --seed 45 --cases 300 --bench --json
```

The verifier generates deterministic cases and compares routing, gate weights,
and MLP outputs with an independent scalar reference that full-sorts experts
and evaluates each accepted route separately. Output and gate comparisons use
`atol = 1e-4` and `rtol = 2e-4`: the absolute difference must be no greater than
`atol + rtol * abs(reference)`. It also checks that no accepted route is lost or
duplicated, inverse metadata matches packed routes, and expert capacities hold.
Expected `Error`-policy capacity failures count as verified cases.

The report includes routing distribution, rejected routes, temporary storage,
and throughput against the scalar reference. `--bench` times the full sparse
route-and-execute path and the independent scalar route-and-execute path on the
same successfully executable cases. It repeats the case set toward 20,000 input
tokens, with at least one and at most 100 rounds; reported tokens per second
use the successful cases' token count times the number of rounds. The benchmark
does not include cases that correctly return a capacity error.

`temporary_bytes_total` sums the reported scratch size across successfully
executed verification cases, and `temporary_bytes_max` is the largest single
case. Per execution, the count is
`accepted_routes * (input_dim + output_dim) * sizeof(f32)`: route-major packed
inputs plus route-major expert outputs. It excludes the final token outputs,
routing metadata, and other allocator overhead. `verification_seconds` covers
the verification loop and, when enabled, the benchmark. `--json` emits a
machine-readable report; omit it for a human-readable summary.
