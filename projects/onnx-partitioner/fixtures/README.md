# Normalized graph fixtures

These small JSON graphs exercise the planner without importing ONNX or loading model weights. The format is intentionally bounded and normalized: each node names its operator, input and output tensor identifiers, and estimated working memory in bytes. Providers declare a memory budget, supported operator set, and relative operator cost for each supported operator.

`chain.json` is a linear graph where CPU and GPU support all operators but have different compute costs. `branch.json` has parallel branches, a join, and an operator unsupported by GPU and NPU; it exercises provider constraints and the cost of crossing provider boundaries. Tensor names are graph edges, so a tensor consumed by a node is produced by the node that lists it in `outputs`; graph inputs need no producer.

Costs are deterministic relative units, not latency predictions. Memory values are estimates supplied by the fixture and are not inferred from weights. The examples use only nonnegative integer costs and byte counts.

`rejections/malformed.json` is deliberately truncated JSON. `rejections/over_budget.json` is structurally valid but gives its only provider a 32-byte budget for a 64-byte node, so it must fail planning with an infeasibility diagnostic.
