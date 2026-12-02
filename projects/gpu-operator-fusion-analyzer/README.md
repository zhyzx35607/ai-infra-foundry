# GPU Operator Fusion Analyzer

This Rust library and deterministic JSON CLI evaluates adjacent operator groups in a bounded tensor graph. It reports legality reasons, estimated global-memory traffic, launches saved, intermediate materialization, and a live-value pressure proxy. Estimates are static and do not model a specific GPU architecture or compiler.

Run the analyzer with `cargo run --manifest-path projects/gpu-operator-fusion-analyzer/Cargo.toml --offline -- projects/gpu-operator-fusion-analyzer/fixtures/legal-chain.json`.

Input tensors provide positive shapes, element byte widths, and either a contiguous axis order or positive explicit strides. Operators identify their inputs and outputs, pointwise or reduction semantics, optional side effects and synchronization barriers, and an optional per-element live-value estimate. `aliasing` lists tensor pairs that share storage and may cause writes to overlap. Candidate groups are contiguous slices of operator order. The report sorts legal groups first, then by estimated byte savings, then operator IDs.

The fixture `legal-chain.json` covers a broadcastable pointwise chain. `rejected-boundaries.json` covers layout, reduction, and alias boundaries. Unit tests also verify shape rejection and stable JSON serialization.
