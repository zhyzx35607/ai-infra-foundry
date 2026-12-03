# GPU Operator Fusion Analyzer

The library and CLI analyze version-1 tensor programs. Tensor values carry bounded static shape extents, element sizes, layouts, optional storage alias sets, and observability flags. Operators refer to values, declare pointwise, reduction, or copy semantics, and can annotate operand access, side effects, and synchronization scope.

Run the CLI with an input file or pipe one program on standard input.

```sh
cargo run --manifest-path projects/gpu-operator-fusion-analyzer/Cargo.toml --offline -- projects/gpu-operator-fusion-analyzer/fixtures/legal-chain.json
```

Every output value is defined in `values`. A layout contains a kind and one stride per dimension, with strides measured in elements. `contiguous` strides must match row-major layout. Pointwise output shapes must equal the broadcast of all operand shapes. A `ValueUse.expected_layout` may state a consumer layout requirement. The operator list must be topologically ordered.

The report ranks legal contiguous producer-consumer groups by estimated memory bytes saved, then launches saved, then operator IDs. It lists rejected adjacent pairs with stable reason codes. Reductions, copies, explicit barriers, side effects, aliased writes, external fan-out, observable intermediates, incompatible layouts, and unsupported index mappings form explicit boundaries.

Traffic counts global reads and writes at each operator's logical access cardinality. Fusion removes the intermediate producer store and consumer read for each internal single-consumer edge. Register pressure is a static live-value proxy based on a 128-thread tile and four values per thread per tensor. The assumptions and risk thresholds are included in each JSON report.

Behavioral fixtures cover a broadcasted pointwise chain, incompatible layouts, a reduction boundary, aliased writes, a pointwise shape mismatch, and a synchronization barrier.
