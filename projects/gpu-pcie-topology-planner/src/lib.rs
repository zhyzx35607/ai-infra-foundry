use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;

mod synthetic;

pub use synthetic::synthetic_request;

const MAX_NODES: usize = 256;
const MAX_LINKS: usize = 1_024;
const MAX_TRANSFERS: usize = 1_024;
const MAX_PLACEMENTS: usize = 128;
const MAX_ID_LENGTH: usize = 64;
const MAX_BANDWIDTH_GBPS: f64 = 1_000_000.0;
const RATE_EPSILON: f64 = 1.0e-10;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Gpu,
    Switch,
    RootComplex,
    NumaNode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PcieLink {
    pub id: String,
    pub a: String,
    pub b: String,
    pub generation: u8,
    pub lanes: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostMemoryPath {
    pub id: String,
    pub numa_node: String,
    pub root_complex: String,
    pub bandwidth_gbps: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Topology {
    pub nodes: Vec<Node>,
    pub links: Vec<PcieLink>,
    pub host_memory_paths: Vec<HostMemoryPath>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    Gpu,
    HostMemory,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub kind: EndpointKind,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub id: String,
    pub source: Endpoint,
    pub destination: Endpoint,
    pub requested_gbps: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub name: String,
    pub gpu_bindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    pub topology: Topology,
    pub transfers: Vec<Transfer>,
    pub placements: Vec<Placement>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Pcie,
    HostMemory,
}

#[derive(Clone, Debug, Serialize)]
pub struct PathHop {
    pub resource_id: String,
    pub kind: ResourceKind,
    pub from: String,
    pub to: String,
    pub capacity_gbps: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BottleneckLink {
    pub resource_id: String,
    pub from: String,
    pub to: String,
    pub utilization: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TransferReport {
    pub transfer_id: String,
    pub source: Endpoint,
    pub destination: Endpoint,
    pub requested_gbps: f64,
    pub predicted_gbps: f64,
    pub path: Vec<PathHop>,
    pub bottleneck_links: Vec<BottleneckLink>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkUtilization {
    pub resource_id: String,
    pub kind: ResourceKind,
    pub from: String,
    pub to: String,
    pub capacity_gbps: f64,
    pub allocated_gbps: f64,
    pub utilization: f64,
    pub transfer_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlacementReport {
    pub name: String,
    pub aggregate_predicted_gbps: f64,
    pub transfers: Vec<TransferReport>,
    pub link_utilization: Vec<LinkUtilization>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub best_placement: Option<String>,
    pub placements: Vec<PlacementReport>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannerError(String);

impl PlannerError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for PlannerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PlannerError {}

#[derive(Clone, Debug)]
struct Edge {
    id: String,
    a: String,
    b: String,
    capacity_gbps: f64,
    kind: ResourceKind,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct DirectedResource {
    edge_index: usize,
    from: String,
    to: String,
}

#[derive(Clone, Debug)]
struct ResolvedTransfer {
    transfer_index: usize,
    source: Endpoint,
    destination: Endpoint,
    resources: Vec<DirectedResource>,
}

#[derive(Clone, Debug)]
struct ResourceState {
    resource: DirectedResource,
    capacity_gbps: f64,
    allocated_gbps: f64,
}

impl Topology {
    fn validate_and_build(&self) -> Result<(HashMap<String, NodeKind>, Vec<Edge>), PlannerError> {
        if self.nodes.is_empty() || self.nodes.len() > MAX_NODES {
            return Err(PlannerError::new(format!(
                "topology must contain between 1 and {MAX_NODES} nodes"
            )));
        }
        if self.links.len() + self.host_memory_paths.len() > MAX_LINKS {
            return Err(PlannerError::new(format!(
                "topology has more than {MAX_LINKS} total links and host-memory paths"
            )));
        }

        let mut nodes = HashMap::with_capacity(self.nodes.len());
        for node in &self.nodes {
            validate_id("node", &node.id)?;
            if nodes.insert(node.id.clone(), node.kind).is_some() {
                return Err(PlannerError::new(format!(
                    "duplicate node id `{}`",
                    node.id
                )));
            }
        }

        let mut resource_ids = HashSet::new();
        let mut edges = Vec::with_capacity(self.links.len() + self.host_memory_paths.len());
        for link in &self.links {
            validate_id("PCIe link", &link.id)?;
            if !resource_ids.insert(link.id.clone()) {
                return Err(PlannerError::new(format!(
                    "duplicate resource id `{}`",
                    link.id
                )));
            }
            if link.a == link.b {
                return Err(PlannerError::new(format!(
                    "PCIe link `{}` cannot connect a node to itself",
                    link.id
                )));
            }
            let a_kind = nodes.get(&link.a).ok_or_else(|| {
                PlannerError::new(format!(
                    "PCIe link `{}` references unknown node `{}`",
                    link.id, link.a
                ))
            })?;
            let b_kind = nodes.get(&link.b).ok_or_else(|| {
                PlannerError::new(format!(
                    "PCIe link `{}` references unknown node `{}`",
                    link.id, link.b
                ))
            })?;
            if matches!(a_kind, NodeKind::NumaNode) || matches!(b_kind, NodeKind::NumaNode) {
                return Err(PlannerError::new(format!(
                    "PCIe link `{}` cannot connect directly to a NUMA node",
                    link.id
                )));
            }
            if !(1..=5).contains(&link.generation) {
                return Err(PlannerError::new(format!(
                    "PCIe link `{}` generation must be between 1 and 5",
                    link.id
                )));
            }
            if !matches!(link.lanes, 1 | 2 | 4 | 8 | 16 | 32) {
                return Err(PlannerError::new(format!(
                    "PCIe link `{}` lane count must be one of 1, 2, 4, 8, 16, or 32",
                    link.id
                )));
            }
            edges.push(Edge {
                id: link.id.clone(),
                a: link.a.clone(),
                b: link.b.clone(),
                capacity_gbps: pcie_lane_bandwidth(link.generation) * f64::from(link.lanes),
                kind: ResourceKind::Pcie,
            });
        }

        for path in &self.host_memory_paths {
            validate_id("host-memory path", &path.id)?;
            if !resource_ids.insert(path.id.clone()) {
                return Err(PlannerError::new(format!(
                    "duplicate resource id `{}`",
                    path.id
                )));
            }
            if path.numa_node == path.root_complex {
                return Err(PlannerError::new(format!(
                    "host-memory path `{}` must connect distinct nodes",
                    path.id
                )));
            }
            if nodes.get(&path.numa_node) != Some(&NodeKind::NumaNode) {
                return Err(PlannerError::new(format!(
                    "host-memory path `{}` must reference a NUMA node as `numa_node`",
                    path.id
                )));
            }
            if nodes.get(&path.root_complex) != Some(&NodeKind::RootComplex) {
                return Err(PlannerError::new(format!(
                    "host-memory path `{}` must reference a root complex",
                    path.id
                )));
            }
            if !path.bandwidth_gbps.is_finite()
                || path.bandwidth_gbps <= 0.0
                || path.bandwidth_gbps > MAX_BANDWIDTH_GBPS
            {
                return Err(PlannerError::new(format!(
                    "host-memory path `{}` bandwidth must be finite, positive, and at most {MAX_BANDWIDTH_GBPS} GB/s",
                    path.id
                )));
            }
            edges.push(Edge {
                id: path.id.clone(),
                a: path.numa_node.clone(),
                b: path.root_complex.clone(),
                capacity_gbps: path.bandwidth_gbps,
                kind: ResourceKind::HostMemory,
            });
        }
        edges.sort_by(|left, right| left.id.cmp(&right.id));
        Ok((nodes, edges))
    }
}

pub fn plan(request: &PlanRequest) -> Result<Report, PlannerError> {
    if request.transfers.is_empty() || request.transfers.len() > MAX_TRANSFERS {
        return Err(PlannerError::new(format!(
            "request must contain between 1 and {MAX_TRANSFERS} transfers"
        )));
    }
    if request.placements.is_empty() || request.placements.len() > MAX_PLACEMENTS {
        return Err(PlannerError::new(format!(
            "request must contain between 1 and {MAX_PLACEMENTS} placements"
        )));
    }

    let (nodes, edges) = request.topology.validate_and_build()?;
    let mut transfer_ids = HashSet::new();
    for transfer in &request.transfers {
        validate_id("transfer", &transfer.id)?;
        if !transfer_ids.insert(transfer.id.clone()) {
            return Err(PlannerError::new(format!(
                "duplicate transfer id `{}`",
                transfer.id
            )));
        }
        if !transfer.requested_gbps.is_finite()
            || transfer.requested_gbps <= 0.0
            || transfer.requested_gbps > MAX_BANDWIDTH_GBPS
        {
            return Err(PlannerError::new(format!(
                "transfer `{}` requested bandwidth must be finite, positive, and at most {MAX_BANDWIDTH_GBPS} GB/s",
                transfer.id
            )));
        }
        validate_endpoint(&transfer.source, &nodes, &transfer.id)?;
        validate_endpoint(&transfer.destination, &nodes, &transfer.id)?;
        if transfer.source == transfer.destination {
            return Err(PlannerError::new(format!(
                "transfer `{}` source and destination must differ",
                transfer.id
            )));
        }
    }

    let mut placement_names = HashSet::new();
    for placement in &request.placements {
        validate_id("placement", &placement.name)?;
        if !placement_names.insert(placement.name.clone()) {
            return Err(PlannerError::new(format!(
                "duplicate placement name `{}`",
                placement.name
            )));
        }
        if placement.gpu_bindings.len() > MAX_NODES {
            return Err(PlannerError::new(format!(
                "placement `{}` has more than {MAX_NODES} GPU bindings",
                placement.name
            )));
        }
        for (logical_gpu, physical_gpu) in &placement.gpu_bindings {
            validate_id("logical GPU", logical_gpu)?;
            validate_id("physical GPU", physical_gpu)?;
            if nodes.get(physical_gpu) != Some(&NodeKind::Gpu) {
                return Err(PlannerError::new(format!(
                    "placement `{}` maps `{logical_gpu}` to unknown GPU `{physical_gpu}`",
                    placement.name
                )));
            }
        }
    }

    let mut reports = Vec::with_capacity(request.placements.len());
    for placement in &request.placements {
        reports.push(plan_placement(request, placement, &edges)?);
    }
    reports.sort_by(|left, right| left.name.cmp(&right.name));
    let best_placement = reports
        .iter()
        .max_by(|left, right| {
            left.aggregate_predicted_gbps
                .partial_cmp(&right.aggregate_predicted_gbps)
                .unwrap_or(Ordering::Equal)
                .then_with(|| right.name.cmp(&left.name))
        })
        .map(|placement| placement.name.clone());

    Ok(Report {
        schema_version: 1,
        best_placement,
        placements: reports,
    })
}

fn plan_placement(
    request: &PlanRequest,
    placement: &Placement,
    edges: &[Edge],
) -> Result<PlacementReport, PlannerError> {
    let mut adjacency: HashMap<String, Vec<(usize, String)>> = HashMap::new();
    for (edge_index, edge) in edges.iter().enumerate() {
        adjacency
            .entry(edge.a.clone())
            .or_default()
            .push((edge_index, edge.b.clone()));
        adjacency
            .entry(edge.b.clone())
            .or_default()
            .push((edge_index, edge.a.clone()));
    }
    for adjacent in adjacency.values_mut() {
        adjacent.sort_by(|left, right| {
            edges[left.0]
                .id
                .cmp(&edges[right.0].id)
                .then_with(|| left.1.cmp(&right.1))
        });
    }

    let mut sorted_transfer_indices: Vec<usize> = (0..request.transfers.len()).collect();
    sorted_transfer_indices.sort_by(|left, right| {
        request.transfers[*left]
            .id
            .cmp(&request.transfers[*right].id)
    });

    let mut resolved = Vec::with_capacity(request.transfers.len());
    for transfer_index in sorted_transfer_indices {
        let transfer = &request.transfers[transfer_index];
        let source = resolve_endpoint(&transfer.source, placement)?;
        let destination = resolve_endpoint(&transfer.destination, placement)?;
        if source.id == destination.id {
            return Err(PlannerError::new(format!(
                "placement `{}` maps transfer `{}` source and destination to the same node `{}`",
                placement.name, transfer.id, source.id
            )));
        }
        let path = find_path(&source.id, &destination.id, &adjacency).ok_or_else(|| {
            PlannerError::new(format!(
                "placement `{}` has no path for transfer `{}` from `{}` to `{}`",
                placement.name, transfer.id, source.id, destination.id
            ))
        })?;
        resolved.push(ResolvedTransfer {
            transfer_index,
            source,
            destination,
            resources: path,
        });
    }

    let mut resources = Vec::<ResourceState>::new();
    let mut resource_indices = HashMap::<DirectedResource, usize>::new();
    let mut transfer_resource_indices = Vec::<Vec<usize>>::with_capacity(resolved.len());
    for transfer in &resolved {
        let mut indices = Vec::with_capacity(transfer.resources.len());
        for resource in &transfer.resources {
            let index = match resource_indices.get(resource) {
                Some(index) => *index,
                None => {
                    let index = resources.len();
                    resources.push(ResourceState {
                        resource: resource.clone(),
                        capacity_gbps: edges[resource.edge_index].capacity_gbps,
                        allocated_gbps: 0.0,
                    });
                    resource_indices.insert(resource.clone(), index);
                    index
                }
            };
            indices.push(index);
        }
        transfer_resource_indices.push(indices);
    }

    let rates = allocate_max_min(
        &request.transfers,
        &resolved,
        &transfer_resource_indices,
        &mut resources,
    );
    let mut link_utilization =
        make_link_utilization(&request.transfers, &resolved, &resources, edges);
    link_utilization.sort_by(|left, right| {
        left.resource_id
            .cmp(&right.resource_id)
            .then_with(|| left.from.cmp(&right.from))
            .then_with(|| left.to.cmp(&right.to))
    });

    let mut transfer_reports = Vec::with_capacity(resolved.len());
    for (resolved_index, transfer) in resolved.iter().enumerate() {
        let request_transfer = &request.transfers[transfer.transfer_index];
        let path = transfer
            .resources
            .iter()
            .map(|resource| {
                let edge = &edges[resource.edge_index];
                PathHop {
                    resource_id: edge.id.clone(),
                    kind: edge.kind.clone(),
                    from: resource.from.clone(),
                    to: resource.to.clone(),
                    capacity_gbps: edge.capacity_gbps,
                }
            })
            .collect();
        let bottleneck_links = if rates[resolved_index]
            < request_transfer.requested_gbps - rate_epsilon(request_transfer.requested_gbps)
        {
            link_utilization
                .iter()
                .filter(|usage| {
                    usage.utilization >= 1.0 - RATE_EPSILON
                        && transfer.resources.iter().any(|resource| {
                            let edge = &edges[resource.edge_index];
                            edge.id == usage.resource_id
                                && resource.from == usage.from
                                && resource.to == usage.to
                        })
                })
                .map(|usage| BottleneckLink {
                    resource_id: usage.resource_id.clone(),
                    from: usage.from.clone(),
                    to: usage.to.clone(),
                    utilization: usage.utilization,
                })
                .collect()
        } else {
            Vec::new()
        };
        transfer_reports.push(TransferReport {
            transfer_id: request_transfer.id.clone(),
            source: transfer.source.clone(),
            destination: transfer.destination.clone(),
            requested_gbps: request_transfer.requested_gbps,
            predicted_gbps: rates[resolved_index],
            path,
            bottleneck_links,
        });
    }
    let aggregate_predicted_gbps = rates.iter().sum();

    Ok(PlacementReport {
        name: placement.name.clone(),
        aggregate_predicted_gbps,
        transfers: transfer_reports,
        link_utilization,
    })
}

fn validate_endpoint(
    endpoint: &Endpoint,
    nodes: &HashMap<String, NodeKind>,
    transfer_id: &str,
) -> Result<(), PlannerError> {
    match endpoint.kind {
        EndpointKind::Gpu => validate_id("logical GPU", &endpoint.id)?,
        EndpointKind::HostMemory => {
            if nodes.get(&endpoint.id) != Some(&NodeKind::NumaNode) {
                return Err(PlannerError::new(format!(
                    "transfer `{transfer_id}` host-memory endpoint `{}` does not reference a NUMA node",
                    endpoint.id
                )));
            }
        }
    }
    Ok(())
}

fn resolve_endpoint(endpoint: &Endpoint, placement: &Placement) -> Result<Endpoint, PlannerError> {
    if endpoint.kind == EndpointKind::HostMemory {
        return Ok(endpoint.clone());
    }
    let physical_gpu = placement.gpu_bindings.get(&endpoint.id).ok_or_else(|| {
        PlannerError::new(format!(
            "placement `{}` does not bind logical GPU `{}`",
            placement.name, endpoint.id
        ))
    })?;
    Ok(Endpoint {
        kind: EndpointKind::Gpu,
        id: physical_gpu.clone(),
    })
}

fn find_path(
    source: &str,
    destination: &str,
    adjacency: &HashMap<String, Vec<(usize, String)>>,
) -> Option<Vec<DirectedResource>> {
    let mut visited = HashSet::new();
    let mut predecessor: HashMap<String, (String, usize)> = HashMap::new();
    let mut pending = VecDeque::new();
    visited.insert(source.to_owned());
    pending.push_back(source.to_owned());

    while let Some(node) = pending.pop_front() {
        if node == destination {
            break;
        }
        for (edge_index, neighbor) in adjacency.get(&node).into_iter().flatten() {
            if visited.insert(neighbor.clone()) {
                predecessor.insert(neighbor.clone(), (node.clone(), *edge_index));
                pending.push_back(neighbor.clone());
            }
        }
    }
    if !visited.contains(destination) {
        return None;
    }

    let mut reversed_path = Vec::new();
    let mut current = destination.to_owned();
    while current != source {
        let (previous, edge_index) = predecessor.get(&current)?.clone();
        reversed_path.push(DirectedResource {
            edge_index,
            from: previous.clone(),
            to: current,
        });
        current = previous;
    }
    reversed_path.reverse();
    Some(reversed_path)
}

fn allocate_max_min(
    transfers: &[Transfer],
    resolved: &[ResolvedTransfer],
    transfer_resource_indices: &[Vec<usize>],
    resources: &mut [ResourceState],
) -> Vec<f64> {
    let mut rates = vec![0.0; resolved.len()];
    let mut active = vec![true; resolved.len()];
    let mut active_count = vec![0usize; resources.len()];

    loop {
        active_count.fill(0);
        for (transfer_index, is_active) in active.iter().enumerate() {
            if *is_active {
                for resource_index in &transfer_resource_indices[transfer_index] {
                    active_count[*resource_index] += 1;
                }
            }
        }

        let mut increment = f64::INFINITY;
        for (transfer_index, is_active) in active.iter().enumerate() {
            if *is_active {
                increment = increment.min(
                    transfers[resolved[transfer_index].transfer_index].requested_gbps
                        - rates[transfer_index],
                );
            }
        }
        for (resource_index, count) in active_count.iter().enumerate() {
            if *count > 0 {
                let remaining = resources[resource_index].capacity_gbps
                    - resources[resource_index].allocated_gbps;
                increment = increment.min(remaining.max(0.0) / *count as f64);
            }
        }
        if !increment.is_finite() || increment <= 0.0 {
            break;
        }

        for (transfer_index, is_active) in active.iter().enumerate() {
            if *is_active {
                rates[transfer_index] += increment;
                for resource_index in &transfer_resource_indices[transfer_index] {
                    resources[*resource_index].allocated_gbps += increment;
                }
            }
        }

        let mut frozen_any = false;
        for transfer_index in 0..active.len() {
            if !active[transfer_index] {
                continue;
            }
            let requested = transfers[resolved[transfer_index].transfer_index].requested_gbps;
            let reached_request = requested - rates[transfer_index] <= rate_epsilon(requested);
            let uses_saturated_resource =
                transfer_resource_indices[transfer_index]
                    .iter()
                    .any(|resource_index| {
                        resources[*resource_index].capacity_gbps
                            - resources[*resource_index].allocated_gbps
                            <= rate_epsilon(resources[*resource_index].capacity_gbps)
                    });
            if reached_request || uses_saturated_resource {
                active[transfer_index] = false;
                frozen_any = true;
            }
        }
        if !frozen_any {
            break;
        }
    }
    rates
}

fn make_link_utilization(
    transfers: &[Transfer],
    resolved: &[ResolvedTransfer],
    resources: &[ResourceState],
    edges: &[Edge],
) -> Vec<LinkUtilization> {
    resources
        .iter()
        .map(|state| {
            let mut transfer_ids: Vec<String> = resolved
                .iter()
                .filter(|transfer| transfer.resources.contains(&state.resource))
                .map(|transfer| transfers[transfer.transfer_index].id.clone())
                .collect();
            transfer_ids.sort();
            let edge = &edges[state.resource.edge_index];
            LinkUtilization {
                resource_id: edge.id.clone(),
                kind: edge.kind.clone(),
                from: state.resource.from.clone(),
                to: state.resource.to.clone(),
                capacity_gbps: state.capacity_gbps,
                allocated_gbps: state.allocated_gbps,
                utilization: (state.allocated_gbps / state.capacity_gbps).min(1.0),
                transfer_ids,
            }
        })
        .collect()
}

fn pcie_lane_bandwidth(generation: u8) -> f64 {
    match generation {
        1 => 0.25,
        2 => 0.5,
        3 => 8.0 * (128.0 / 130.0) / 8.0,
        4 => 16.0 * (128.0 / 130.0) / 8.0,
        5 => 32.0 * (128.0 / 130.0) / 8.0,
        _ => unreachable!("generation is validated before capacity calculation"),
    }
}

fn rate_epsilon(rate: f64) -> f64 {
    RATE_EPSILON * rate.max(f64::MIN_POSITIVE)
}

fn validate_id(kind: &str, id: &str) -> Result<(), PlannerError> {
    if id.is_empty()
        || id.len() > MAX_ID_LENGTH
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(PlannerError::new(format!(
            "{kind} id must contain 1 to {MAX_ID_LENGTH} ASCII letters, digits, dots, underscores, or hyphens"
        )));
    }
    Ok(())
}
