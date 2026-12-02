# NUMA placement planner

The standalone Rust CLI evaluates worker CPU affinity and memory-region locality without changing host settings. Input is bounded to 64 NUMA nodes, 4,096 CPUs per node, and 4,096 workers or regions. `access_bytes` is a region-by-node matrix of estimated accesses; the reported penalty uses one unit per remote access byte and is a comparison estimate, not a hardware latency measurement.

Run with `cargo run --offline --manifest-path projects/numa-placement-planner/Cargo.toml -- projects/numa-placement-planner/fixtures/locality.json`. Set the `policy` field to `locality_first`, `capacity_constrained`, or `balanced`. The JSON result includes placements with explanations, local and remote access totals, and capacity violations.

Regions are allocated in descending size order with ID tie-breaks. Locality-first maximizes each region's observed access bytes on its selected node. Capacity-constrained prefers nodes with enough remaining memory before locality. Balanced minimizes assigned memory before locality. When constraints make a capacity fit impossible, the planner still returns a candidate and explicitly lists the over-capacity nodes. Worker CPU choices honor each worker's allowed CPU set; policies control preferred-node handling and spread workers across nodes.
