# Model Activation Planner

A hardware-independent Go CLI that estimates activation tensor storage and
chooses activation checkpoint boundaries for a caller-supplied memory budget.

Run from this directory with `go run .`. Input is one JSON object on stdin.
The operation is `estimate` or `plan`. `microbatch` is multiplied by every
listed layer shape; each layer's precision is specified in `precision_bits`,
or inherited from `default_precision_bits`. Byte sizes round up to whole bytes.

Example:

```json
{"operation":"plan","microbatch":1,"default_precision_bits":16,"memory_budget_bytes":4096,"layers":[{"name":"embed","shape":[128,768]},{"name":"block","shape":[128,768]},{"name":"head","shape":[128,32000]}]}
```

The planner models a checkpoint as a retained layer output and counts replayed
layer executions within segments. Its reported memory includes activation
outputs and checkpoints only; parameters, gradients, optimizer state, kernel
workspaces, allocator fragmentation, and framework-specific saved tensors are
excluded. A checkpoint boundary is represented by the output index after that
layer. Layer, dimension, microbatch, and precision limits are enforced to keep
input bounded; tensor multiplication, accumulation, and byte conversion use
overflow-safe arithmetic.
