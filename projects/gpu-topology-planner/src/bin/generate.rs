use gpu_topology_planner::{Device, Edge, Link, NumaNode, Shard, Topology, Workload};
use std::{env, process};
fn main() {
    if let Err(e) = run() {
        eprintln!("gpu-topology-generate: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = env::args().skip(1).collect();
    if a.len() != 1 {
        return Err("usage: gpu-topology-generate <seed>".into());
    }
    let mut x: u64 = a[0].parse()?;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let nodes = vec![NumaNode { id: "n0".into() }, NumaNode { id: "n1".into() }];
    let devices = (0..4)
        .map(|i| Device {
            id: format!("gpu{i}"),
            numa_node: format!("n{}", i / 2),
            memory_bytes: 12_000 + next() % 4_001,
        })
        .collect::<Vec<_>>();
    let mut links = Vec::new();
    for i in 0..4 {
        for j in i + 1..4 {
            links.push(Link {
                source: format!("gpu{i}"),
                target: format!("gpu{j}"),
                bandwidth_bytes_per_sec: if i / 2 == j / 2 {
                    300_000_000_000
                } else {
                    50_000_000_000
                },
                latency_ns: if i / 2 == j / 2 { 400 } else { 2_000 },
            })
        }
    }
    let shards = (0..5)
        .map(|i| Shard {
            id: format!("s{i}"),
            memory_bytes: 1_000 + next() % 5_000,
            allowed_devices: None,
            required_numa_node: None,
        })
        .collect();
    let edges = (0..6)
        .map(|i| Edge {
            source: format!("s{}", i % 5),
            target: format!("s{}", (i + 1) % 5),
            bytes: 1_000_000 + next() % 10_000_000,
        })
        .collect();
    let doc = serde_json::json!({"topology":Topology{schema_version:1,devices,numa_nodes:nodes,links},"workload":Workload{schema_version:1,shards,edges},"weights":{"communication":1.0,"imbalance":0.1,"locality":0.0}});
    println!("{}", serde_json::to_string_pretty(&doc)?);
    Ok(())
}
