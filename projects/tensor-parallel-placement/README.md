# Tensor Parallel Placement Planner

A hardware-independent Go planner assigns tensor-parallel ranks to a bounded, undirected device/link graph. Links have finite byte-per-second bandwidth and microsecond latency; devices have byte capacities. It estimates ring reduce-scatter/all-gather and binary-tree collective communication, checks per-rank memory, and reports infeasibility reasons.

Run `go run ./cmd/tpp -input testdata/ring.json`. Input JSON has `topology`, `workload`, and optional `config.weights` members. Objective weights are nonnegative latency, serialization time, and hop count coefficients. An all-zero weight object defaults to latency plus serialization time with no hop penalty. Search is exhaustive for at most 12 devices and anchors ring rank 0 to the lowest-index device in each selected subset to remove equivalent rank rotations; input device order resolves ties deterministically.

For each collective transfer, shortest paths minimize latency plus serialization time for that transfer's bytes. Reported communication cost sums link latency and serialization estimates over transfer paths. The model does not account for overlap, contention, protocol overhead, or hardware-specific collective implementations. Links are bidirectional with equal properties. Malformed schemas return a diagnostic; infeasible plans return JSON and exit status 1.
