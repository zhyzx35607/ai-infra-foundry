# Collective topology cost model

Deterministic, hardware-free communication estimates for ring and binary-tree collective schedules.

Topology JSON contains an ordered `gpus` list and directed `links`. Every link has `from`, `to`, `bandwidth_bytes_per_sec`, `latency_sec` and `shared_resource`. Add both directions where required; schedules fail clearly if a required directed edge is absent. Shared-resource names identify links that share a serialized bottleneck.

Run `cargo run -- --topology fixtures/ring.json --message-bytes 1024,1048576`. The JSON result contains per-phase transfers, bytes, startup and payload time, critical path, aggregate resource time and assumptions. `--collectives` accepts comma-separated `all_reduce,all_gather,reduce_scatter`; `--algorithms` accepts `ring,tree`.

Ring phases model concurrent neighbor transfers with equal partitioning (integer remainder is discarded). Tree phases use a deterministic binary reduction schedule; all-gather reverses edge direction. Tree all-reduce doubles the reduction schedule cost to account for a broadcast pass. In each phase the critical path is the largest shared-resource service load, and aggregate time is the sum of resource loads. This abstracts routing, reduction compute, protocol overhead, chunk pipelining, and resource sharing across phases. These estimates compare schedules under stated assumptions; they are not hardware predictions.
