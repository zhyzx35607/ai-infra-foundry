use crate::{
    Endpoint, EndpointKind, HostMemoryPath, Node, NodeKind, PcieLink, Placement, PlanRequest,
    Topology, Transfer,
};
use std::collections::BTreeMap;

pub fn synthetic_request(name: &str) -> Result<PlanRequest, String> {
    match name {
        "single-root" => Ok(single_root()),
        "multi-switch" => Ok(multi_switch()),
        _ => Err(format!(
            "unknown synthetic topology `{name}`. Choose `single-root` or `multi-switch`"
        )),
    }
}

fn single_root() -> PlanRequest {
    PlanRequest {
        topology: Topology {
            nodes: vec![
                node("gpu0", NodeKind::Gpu),
                node("gpu1", NodeKind::Gpu),
                node("gpu2", NodeKind::Gpu),
                node("switch0", NodeKind::Switch),
                node("switch1", NodeKind::Switch),
                node("root0", NodeKind::RootComplex),
                node("numa0", NodeKind::NumaNode),
            ],
            links: vec![
                pcie("gpu0-switch0", "gpu0", "switch0", 4, 16),
                pcie("gpu2-switch0", "gpu2", "switch0", 4, 16),
                pcie("switch0-root0", "switch0", "root0", 4, 8),
                pcie("root0-switch1", "root0", "switch1", 4, 16),
                pcie("switch1-gpu1", "switch1", "gpu1", 4, 16),
            ],
            host_memory_paths: vec![memory_path("numa0-root0", "numa0", "root0", 64.0)],
        },
        transfers: vec![
            transfer("gpu0-to-gpu1", gpu("logical0"), gpu("logical1"), 24.0),
            transfer("gpu2-to-gpu1", gpu("logical2"), gpu("logical1"), 24.0),
            transfer("host-to-gpu1", host_memory("numa0"), gpu("logical1"), 20.0),
        ],
        placements: vec![placement(
            "single-root",
            &[
                ("logical0", "gpu0"),
                ("logical1", "gpu1"),
                ("logical2", "gpu2"),
            ],
        )],
    }
}

fn multi_switch() -> PlanRequest {
    PlanRequest {
        topology: Topology {
            nodes: vec![
                node("gpu0", NodeKind::Gpu),
                node("gpu1", NodeKind::Gpu),
                node("gpu2", NodeKind::Gpu),
                node("gpu3", NodeKind::Gpu),
                node("switch0", NodeKind::Switch),
                node("switch1", NodeKind::Switch),
                node("root0", NodeKind::RootComplex),
                node("root1", NodeKind::RootComplex),
                node("numa0", NodeKind::NumaNode),
                node("numa1", NodeKind::NumaNode),
            ],
            links: vec![
                pcie("gpu0-switch0", "gpu0", "switch0", 4, 16),
                pcie("gpu1-switch0", "gpu1", "switch0", 4, 16),
                pcie("switch0-root0", "switch0", "root0", 4, 16),
                pcie("gpu2-switch1", "gpu2", "switch1", 4, 16),
                pcie("gpu3-switch1", "gpu3", "switch1", 4, 16),
                pcie("switch1-root1", "switch1", "root1", 4, 16),
                pcie("root0-root1", "root0", "root1", 5, 16),
            ],
            host_memory_paths: vec![
                memory_path("numa0-root0", "numa0", "root0", 96.0),
                memory_path("numa1-root1", "numa1", "root1", 96.0),
            ],
        },
        transfers: vec![
            transfer("pair-a", gpu("source-a"), gpu("destination-a"), 24.0),
            transfer("pair-b", gpu("source-b"), gpu("destination-b"), 24.0),
        ],
        placements: vec![
            placement(
                "compact",
                &[
                    ("source-a", "gpu0"),
                    ("destination-a", "gpu1"),
                    ("source-b", "gpu0"),
                    ("destination-b", "gpu1"),
                ],
            ),
            placement(
                "spread",
                &[
                    ("source-a", "gpu0"),
                    ("destination-a", "gpu1"),
                    ("source-b", "gpu2"),
                    ("destination-b", "gpu3"),
                ],
            ),
        ],
    }
}

fn node(id: &str, kind: NodeKind) -> Node {
    Node {
        id: id.to_owned(),
        kind,
    }
}

fn pcie(id: &str, a: &str, b: &str, generation: u8, lanes: u8) -> PcieLink {
    PcieLink {
        id: id.to_owned(),
        a: a.to_owned(),
        b: b.to_owned(),
        generation,
        lanes,
    }
}

fn memory_path(
    id: &str,
    numa_node: &str,
    root_complex: &str,
    bandwidth_gbps: f64,
) -> HostMemoryPath {
    HostMemoryPath {
        id: id.to_owned(),
        numa_node: numa_node.to_owned(),
        root_complex: root_complex.to_owned(),
        bandwidth_gbps,
    }
}

fn gpu(id: &str) -> Endpoint {
    Endpoint {
        kind: EndpointKind::Gpu,
        id: id.to_owned(),
    }
}

fn host_memory(id: &str) -> Endpoint {
    Endpoint {
        kind: EndpointKind::HostMemory,
        id: id.to_owned(),
    }
}

fn transfer(id: &str, source: Endpoint, destination: Endpoint, requested_gbps: f64) -> Transfer {
    Transfer {
        id: id.to_owned(),
        source,
        destination,
        requested_gbps,
    }
}

fn placement(name: &str, bindings: &[(&str, &str)]) -> Placement {
    Placement {
        name: name.to_owned(),
        gpu_bindings: bindings
            .iter()
            .map(|(logical, physical)| (logical.to_string(), physical.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}
