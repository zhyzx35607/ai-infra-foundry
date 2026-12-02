# Transformer operator fusion planner

A deterministic, GPU-independent Rust planner for small transformer operator DAGs. The input JSON describes topologically ordered nodes with shape, dtype, layout, dependencies, and optional fusion boundaries. Supported fusion families are elementwise chains, normalization pairs, and attention-adjacent scale/mask/softmax operations. Matmul and input nodes provide DAG structure but are not fusion candidates.

Run `cargo run --offline -- fixtures/transformer.json`. Output contains every adjacent connected same-family pair, its legality, rejection reasons, modeled intermediate bytes, launch savings, a shape-based register-pressure proxy, and latency savings. Ranking sorts legal opportunities by estimated latency savings with stable node-name tie breaking.

The model is deliberately comparative rather than a device performance predictor. Launch time and effective bandwidth can be overridden in the input. Inputs are limited to 1 MiB and 512 nodes; dimensions and total elements are bounded to prevent pathological allocations and arithmetic overflow.
