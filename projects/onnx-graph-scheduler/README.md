# ONNX Graph Scheduler

Reads the bounded protobuf subset needed for ONNX `ModelProto.graph`, including nodes and initializer dimensions/type/name, then emits a deterministic dependency plan. It accepts models up to 64 MiB and limits each protobuf message to one million fields. External tensor data is not read.

```sh
cargo run --offline --manifest-path projects/onnx-graph-scheduler/Cargo.toml -- model.onnx
```

JSON contains stable node indices in topological order, parallel-ready levels, unresolved tensor references, a closed node-index cycle path, and inclusive first/last schedule positions for each referenced or produced tensor. Peak live-value count and known initializer bytes are estimates; output tensor sizes require value-info shape metadata and are not inferred by this planner. Cyclic nodes are omitted from the valid order.
