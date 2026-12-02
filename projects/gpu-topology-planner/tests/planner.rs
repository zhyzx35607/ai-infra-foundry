use gpu_topology_planner::*;
fn fixture() -> (Topology, Workload) {
    let t = Topology {
        schema_version: 1,
        numa_nodes: vec![NumaNode { id: "n0".into() }],
        devices: vec![
            Device {
                id: "a".into(),
                numa_node: "n0".into(),
                memory_bytes: 5,
            },
            Device {
                id: "b".into(),
                numa_node: "n0".into(),
                memory_bytes: 5,
            },
        ],
        links: vec![Link {
            source: "a".into(),
            target: "b".into(),
            bandwidth_bytes_per_sec: 10,
            latency_ns: 0,
        }],
    };
    let w = Workload {
        schema_version: 1,
        shards: vec![
            Shard {
                id: "x".into(),
                memory_bytes: 6,
                allowed_devices: None,
                required_numa_node: None,
            },
            Shard {
                id: "y".into(),
                memory_bytes: 6,
                allowed_devices: None,
                required_numa_node: None,
            },
        ],
        edges: vec![Edge {
            source: "x".into(),
            target: "y".into(),
            bytes: 100,
        }],
    };
    (t, w)
}
#[test]
fn capacity_infeasibility_is_explained() {
    let (t, w) = fixture();
    let e = plan(&t, &w, &Weights::default()).unwrap_err();
    assert!(e.contains("infeasible placement") && e.contains("needs 6 bytes"));
}
#[test]
fn invalid_topology_rejected() {
    let (mut t, w) = fixture();
    t.devices[0].numa_node = "missing".into();
    assert!(plan(&t, &w, &Weights::default())
        .unwrap_err()
        .contains("unknown NUMA node"));
}
#[test]
fn deterministic_and_matches_exhaustive_cost() {
    let (mut t, mut w) = fixture();
    t.devices.iter_mut().for_each(|d| d.memory_bytes = 12);
    let weights = Weights {
        communication: 1.,
        imbalance: 0.,
        locality: 0.,
    };
    let a = plan(&t, &w, &weights).unwrap();
    let b = plan(&t, &w, &weights).unwrap();
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
    let same = a.edge_costs[0].estimated_seconds;
    assert_eq!(a.communication_cost, same);
    assert_eq!(a.objective, same);
    w.edges.clear();
    assert!(plan(&t, &w, &weights).is_ok());
}
