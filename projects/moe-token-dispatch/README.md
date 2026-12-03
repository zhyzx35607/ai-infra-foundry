# Capacity-aware MoE token dispatch

This crate implements deterministic top-k routing, expert-major token packing, and weighted inverse scatter using CPU-only Rust. It is intended as a small dispatch core that model code can call without hiding capacity behavior or route ordering.

## Routing semantics

`route_tokens` accepts row-major token-by-expert `f32` logits. It rejects non-finite values and malformed shapes. Equal logits are ordered by ascending expert index. Capacities are applied in token order and selected-score order.

`GateNormalization::SelectedSoftmax` normalizes only the selected logits. `GateNormalization::FullSoftmax` computes the denominator across all experts and retains the selected probabilities. Weights are computed before capacity enforcement, so `Drop` does not renormalize routes that survive an overflow. `Reject` returns the first overflowing token and expert. `Drop` skips only that assignment and records `dropped_routes`.

## Packing and scatter

`pack_routes` performs stable counting-sort packing. Routes are contiguous by expert, and token order is preserved within each expert. `expert_offsets` has `expert_count + 1` entries. The caller supplies a maximum logical allocation budget, which includes packed token indices, route weights, offsets, and the temporary expert cursor. The resulting `allocation_bytes` records that peak logical size.

`weighted_inverse_scatter` consumes expert outputs in packed-route-major order and accumulates each route into its token output with its gate weight. Accumulation follows expert-major route order in `f64`. Tokens with no accepted routes receive all-zero output values.

## Commands

Run a deterministic reference comparison over randomized inputs and explicit skew, saturation, empty-expert, reject, drop, and empty-batch cases:

```sh
cargo run --release -- verify --seed 46 --cases 500
```

Benchmark the full routing, packing, and scatter path against a straightforward reference dispatcher:

```sh
cargo run --release -- bench --tokens 32768 --experts 64 --top-k 2 --width 128
```

Run formatting, lint, and behavior checks with:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release
```
