# GPU PCIe topology planner

A standalone Rust planner for GPU-to-GPU and host-to-GPU traffic. It discovers routes through PCIe links and host-memory paths, estimates concurrent transfer bandwidth, and compares GPU placements with per-link utilization and bottleneck details. The model uses decimal GB/s and PCIe Gen1–Gen5 encoded link rates. It does not require a GPU runtime.

## Run

Pass a request file or provide JSON on standard input. Output is a deterministic JSON report.

```sh
cargo run --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml -- request.json
cargo run --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml < request.json
```

Generate reports for built-in single-root or multi-switch synthetic topologies with:

```sh
cargo run --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml -- --synthetic single-root
cargo run --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml -- --synthetic multi-switch
```

## Request format

Requests contain a topology, concurrent directed transfers, and placement alternatives. GPU endpoint IDs in transfers are logical IDs resolved through each placement's `gpu_bindings`. Host-memory endpoints name a NUMA node. PCIe links and host-memory paths are bidirectional, with independent capacity in each direction. Concurrent flows share saturated directed resources using max-min fair allocation. Their requested rates are upper bounds, in GB/s.

```json
{
  "topology": {
    "nodes": [
      {"id": "gpu0", "kind": "gpu"},
      {"id": "gpu1", "kind": "gpu"},
      {"id": "switch0", "kind": "switch"},
      {"id": "root0", "kind": "root_complex"},
      {"id": "numa0", "kind": "numa_node"}
    ],
    "links": [
      {"id": "gpu0-link", "a": "gpu0", "b": "switch0", "generation": 4, "lanes": 16},
      {"id": "gpu1-link", "a": "gpu1", "b": "switch0", "generation": 4, "lanes": 16},
      {"id": "root-link", "a": "switch0", "b": "root0", "generation": 4, "lanes": 16}
    ],
    "host_memory_paths": [
      {"id": "numa0-memory", "numa_node": "numa0", "root_complex": "root0", "bandwidth_gbps": 40.0}
    ]
  },
  "transfers": [
    {
      "id": "peer-copy",
      "source": {"kind": "gpu", "id": "worker-a"},
      "destination": {"kind": "gpu", "id": "worker-b"},
      "requested_gbps": 20.0
    },
    {
      "id": "host-upload",
      "source": {"kind": "host_memory", "id": "numa0"},
      "destination": {"kind": "gpu", "id": "worker-a"},
      "requested_gbps": 12.0
    }
  ],
  "placements": [
    {
      "name": "nearby-gpus",
      "gpu_bindings": {"worker-a": "gpu0", "worker-b": "gpu1"}
    }
  ]
}
```

The bounded schema allows at most 256 nodes, 1,024 combined PCIe links and host-memory paths, 1,024 transfers, and 128 placements. IDs are limited to 64 ASCII characters, and requested and host-memory bandwidths are capped at 1,000,000 GB/s. It validates node and resource references, link parameters, endpoints, and placement bindings. A transfer with no route is reported as an error. Route selection chooses the fewest-link path and breaks ties by resource ID. PCIe link capacity per lane is 0.25 GB/s for Gen1, 0.5 for Gen2, approximately 0.984615 for Gen3, 1.969231 for Gen4, and 3.938462 for Gen5. Host-memory path capacity is supplied directly.

The report includes each placement's resolved paths, predicted transfer rates, directed link utilization, and saturated-link bottleneck explanations. `best_placement` identifies the highest aggregate predicted bandwidth, with placement name as a deterministic tie-breaker. PCIe rates are encoding-adjusted link ceilings. Transaction-layer overhead, GPU scheduling, and device-specific routing are not modeled.

## Verify

```sh
cargo test --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml
cargo clippy --offline --manifest-path projects/gpu-pcie-topology-planner/Cargo.toml --all-targets -- -D warnings
```
