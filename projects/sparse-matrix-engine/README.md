# Sparse Matrix Engine

A standalone Rust sparse matrix library and JSON command-line tool for bounded COO ingestion, canonical duplicate summation, validated CSR/CSC conversion, SpMV, transpose, and transparent format cost planning.

Run a command with one compact JSON object on stdin:

```sh
printf '%s\n' '{"command":"convert","format":"all","rows":2,"cols":3,"entries":[[0,1,2.0],[1,0,4.0]],"max_entries":100}' | cargo run --manifest-path projects/sparse-matrix-engine/Cargo.toml
printf '%s\n' '{"command":"plan","rows":1000,"cols":100,"nnz":250,"workload":{"spmv":20,"transpose":1}}' | cargo run --manifest-path projects/sparse-matrix-engine/Cargo.toml
```

Commands are `convert`, `execute`, `plan`, and `benchmark`. The benchmark command generates a deterministic workload estimate from dimensions and nonzero count. Planner costs are operation counts plus storage bytes, so they expose shape and workload effects without claiming hardware-calibrated timings. COO duplicates are summed in stable coordinate order, and exact zero sums are omitted. CSR and CSC inputs require strictly ordered, unique inner indices.
