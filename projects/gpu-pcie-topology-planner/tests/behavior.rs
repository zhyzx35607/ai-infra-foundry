use std::collections::BTreeMap;

use gpu_pcie_topology_planner::{
    plan, Endpoint, EndpointKind, HostMemoryPath, Node, NodeKind, PcieLink, Placement, PlanRequest,
    ResourceKind, Topology, Transfer,
};

const GEN4_X1_GBPS: f64 = 1.9692307692307693;
const GEN4_X16_GBPS: f64 = 31.50769230769231;

fn node(id: &str, kind: NodeKind) -> Node {
    Node {
        id: id.to_owned(),
        kind,
    }
}

fn link(id: &str, a: &str, b: &str, generation: u8, lanes: u8) -> PcieLink {
    PcieLink {
        id: id.to_owned(),
        a: a.to_owned(),
        b: b.to_owned(),
        generation,
        lanes,
    }
}

fn gpu(id: &str) -> Endpoint {
    Endpoint {
        kind: EndpointKind::Gpu,
        id: id.to_owned(),
    }
}

fn placement(gpu_bindings: BTreeMap<String, String>) -> Placement {
    Placement {
        name: "default".to_owned(),
        gpu_bindings,
    }
}

fn request(topology: Topology, transfers: Vec<Transfer>) -> PlanRequest {
    let mut gpu_bindings = BTreeMap::new();
    for transfer in &transfers {
        for endpoint in [&transfer.source, &transfer.destination] {
            if matches!(&endpoint.kind, EndpointKind::Gpu) {
                gpu_bindings.insert(endpoint.id.clone(), endpoint.id.clone());
            }
        }
    }
    PlanRequest {
        topology,
        transfers,
        placements: vec![placement(gpu_bindings)],
    }
}

fn transfer(id: &str, source: &str, destination: &str, requested_gbps: f64) -> Transfer {
    Transfer {
        id: id.to_owned(),
        source: gpu(source),
        destination: gpu(destination),
        requested_gbps,
    }
}

#[test]
fn gen4_x16_link_caps_a_transfer_at_its_encoded_lane_rate() {
    let topology = Topology {
        nodes: vec![node("gpu-a", NodeKind::Gpu), node("gpu-b", NodeKind::Gpu)],
        links: vec![link("x16", "gpu-a", "gpu-b", 4, 16)],
        host_memory_paths: vec![],
    };
    let report = plan(&request(
        topology,
        vec![transfer("copy", "gpu-a", "gpu-b", 40.0)],
    ))
    .unwrap();

    let result = &report.placements[0].transfers[0];
    assert!((result.predicted_gbps - GEN4_X16_GBPS).abs() < 1e-9);
}

#[test]
fn concurrent_transfers_share_only_their_common_directed_uplink() {
    let topology = Topology {
        nodes: vec![
            node("gpu-a", NodeKind::Gpu),
            node("gpu-b", NodeKind::Gpu),
            node("left", NodeKind::Switch),
            node("root", NodeKind::RootComplex),
            node("right", NodeKind::Switch),
            node("gpu-c", NodeKind::Gpu),
            node("gpu-d", NodeKind::Gpu),
        ],
        links: vec![
            link("a-left", "gpu-a", "left", 5, 16),
            link("b-left", "gpu-b", "left", 5, 16),
            link("narrow-uplink", "left", "root", 4, 1),
            link("root-right", "root", "right", 5, 16),
            link("right-c", "right", "gpu-c", 5, 16),
            link("right-d", "right", "gpu-d", 5, 16),
        ],
        host_memory_paths: vec![],
    };
    let report = plan(&request(
        topology,
        vec![
            transfer("first", "gpu-a", "gpu-c", 10.0),
            transfer("second", "gpu-b", "gpu-d", 10.0),
        ],
    ))
    .unwrap();

    let placement = &report.placements[0];
    let expected_share = GEN4_X1_GBPS / 2.0;
    assert_eq!(placement.transfers.len(), 2);
    for transfer in &placement.transfers {
        assert!((transfer.predicted_gbps - expected_share).abs() < 1e-9);
    }
    let uplink = placement
        .link_utilization
        .iter()
        .find(|usage| usage.resource_id == "narrow-uplink")
        .expect("the shared PCIe uplink should appear in the report");
    assert!((uplink.utilization - 1.0).abs() < 1e-9);
}

#[test]
fn disjoint_links_each_retain_their_full_capacity() {
    let topology = Topology {
        nodes: vec![
            node("gpu-a", NodeKind::Gpu),
            node("gpu-b", NodeKind::Gpu),
            node("gpu-c", NodeKind::Gpu),
            node("gpu-d", NodeKind::Gpu),
        ],
        links: vec![
            link("path-a", "gpu-a", "gpu-b", 4, 1),
            link("path-b", "gpu-c", "gpu-d", 4, 1),
        ],
        host_memory_paths: vec![],
    };
    let report = plan(&request(
        topology,
        vec![
            transfer("first", "gpu-a", "gpu-b", 10.0),
            transfer("second", "gpu-c", "gpu-d", 10.0),
        ],
    ))
    .unwrap();

    for transfer in &report.placements[0].transfers {
        assert!((transfer.predicted_gbps - GEN4_X1_GBPS).abs() < 1e-9);
    }
    assert!(report.placements[0]
        .link_utilization
        .iter()
        .all(|usage| (usage.utilization - 1.0).abs() < 1e-9));
}

#[test]
fn disconnected_endpoints_report_a_missing_route() {
    let topology = Topology {
        nodes: vec![node("gpu-a", NodeKind::Gpu), node("gpu-b", NodeKind::Gpu)],
        links: vec![],
        host_memory_paths: vec![],
    };
    assert!(plan(&request(
        topology,
        vec![transfer("copy", "gpu-a", "gpu-b", 1.0)],
    ))
    .is_err());
}

#[test]
fn host_memory_endpoint_uses_its_numa_path_as_the_bottleneck() {
    let topology = Topology {
        nodes: vec![
            node("numa0", NodeKind::NumaNode),
            node("root0", NodeKind::RootComplex),
            node("gpu0", NodeKind::Gpu),
        ],
        links: vec![link("root-gpu", "root0", "gpu0", 5, 16)],
        host_memory_paths: vec![HostMemoryPath {
            id: "dram0-path".to_owned(),
            numa_node: "numa0".to_owned(),
            root_complex: "root0".to_owned(),
            bandwidth_gbps: 8.0,
        }],
    };
    let report = plan(&request(
        topology,
        vec![Transfer {
            id: "host-copy".to_owned(),
            source: Endpoint {
                kind: EndpointKind::HostMemory,
                id: "numa0".to_owned(),
            },
            destination: gpu("gpu0"),
            requested_gbps: 20.0,
        }],
    ))
    .unwrap();

    let result = &report.placements[0].transfers[0];
    assert!((result.predicted_gbps - 8.0).abs() < 1e-9);
    let memory_hop = result
        .path
        .iter()
        .find(|hop| hop.resource_id == "dram0-path")
        .expect("the NUMA host-memory path should appear in the route");
    assert_eq!(memory_hop.kind, ResourceKind::HostMemory);
    assert!(result
        .bottleneck_links
        .iter()
        .any(|link| link.resource_id == "dram0-path"));
}

#[test]
fn tiny_disjoint_host_memory_capacities_are_preserved() {
    let topology = Topology {
        nodes: vec![
            node("numa0", NodeKind::NumaNode),
            node("root0", NodeKind::RootComplex),
            node("gpu0", NodeKind::Gpu),
            node("numa1", NodeKind::NumaNode),
            node("root1", NodeKind::RootComplex),
            node("gpu1", NodeKind::Gpu),
        ],
        links: vec![
            link("root0-gpu0", "root0", "gpu0", 5, 16),
            link("root1-gpu1", "root1", "gpu1", 5, 16),
        ],
        host_memory_paths: vec![
            HostMemoryPath {
                id: "dram0-path".to_owned(),
                numa_node: "numa0".to_owned(),
                root_complex: "root0".to_owned(),
                bandwidth_gbps: 1.0e-12,
            },
            HostMemoryPath {
                id: "dram1-path".to_owned(),
                numa_node: "numa1".to_owned(),
                root_complex: "root1".to_owned(),
                bandwidth_gbps: 1.1e-12,
            },
        ],
    };
    let report = plan(&request(
        topology,
        vec![
            Transfer {
                id: "tiny-a".to_owned(),
                source: Endpoint {
                    kind: EndpointKind::HostMemory,
                    id: "numa0".to_owned(),
                },
                destination: gpu("gpu0"),
                requested_gbps: 1.0,
            },
            Transfer {
                id: "tiny-b".to_owned(),
                source: Endpoint {
                    kind: EndpointKind::HostMemory,
                    id: "numa1".to_owned(),
                },
                destination: gpu("gpu1"),
                requested_gbps: 1.0,
            },
        ],
    ))
    .unwrap();

    let transfers = &report.placements[0].transfers;
    let predicted_rate = |transfer_id: &str| {
        transfers
            .iter()
            .find(|transfer| transfer.transfer_id == transfer_id)
            .expect("transfer should be present in report")
            .predicted_gbps
    };
    assert_eq!(predicted_rate("tiny-a"), 1.0e-12);
    assert_eq!(predicted_rate("tiny-b"), 1.1e-12);
}

#[test]
fn invalid_link_endpoints_and_widths_are_rejected() {
    let nodes = vec![node("gpu-a", NodeKind::Gpu), node("gpu-b", NodeKind::Gpu)];
    let unknown_endpoint = Topology {
        nodes: nodes.clone(),
        links: vec![link("broken", "gpu-a", "missing", 4, 16)],
        host_memory_paths: vec![],
    };
    assert!(plan(&request(
        unknown_endpoint,
        vec![transfer("copy", "gpu-a", "gpu-b", 1.0)],
    ))
    .is_err());

    let zero_width = Topology {
        nodes,
        links: vec![link("zero-width", "gpu-a", "gpu-b", 4, 0)],
        host_memory_paths: vec![],
    };
    assert!(plan(&request(
        zero_width,
        vec![transfer("copy", "gpu-a", "gpu-b", 1.0)],
    ))
    .is_err());
}
