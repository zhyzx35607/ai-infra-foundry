# CPU Kernel Fusion Planner

A standalone deterministic planner for version 1 typed operator graphs. Graph JSON specifies unique node IDs, operator type, input node IDs, and output tensor shape, dtype, and layout. `side_effect` and `externally_visible` are optional booleans and default to false.

```sh
cargo run --manifest-path Cargo.toml -- fixtures/linear.json
cargo run --manifest-path Cargo.toml -- fixtures/branched.json --compute-weight 1 --memory-weight 0.001
cargo bench --manifest-path Cargo.toml --bench synthetic
```

The planner validates known operators, arities, dimensions, references, shape compatibility, and dependency acyclicity. It only fuses single-consumer edges with matching dtype and layout when neither endpoint has visible side effects. Each accepted maximal linear run reports eliminated launches and bytes of intermediate output that need not be materialized. Cost score is `compute_weight * launches_saved + intermediate_memory_weight * bytes_saved`. Rejected input boundaries, branches, conversions, and side effects include reasons in the JSON report.
