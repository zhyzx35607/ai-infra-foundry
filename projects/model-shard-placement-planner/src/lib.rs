use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_DEVICES: usize = 128;
pub const MAX_SHARDS: usize = 1024;
pub const MAX_LINKS: usize = 4096;
pub const MAX_BYTES: u64 = 1_u64 << 60;
pub const MAX_SEARCH_NODES: usize = 2_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub devices: Vec<Device>,
    pub links: Vec<Link>,
    pub shards: Vec<Shard>,
    #[serde(default)]
    pub constraints: Constraints,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub memory_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
    #[serde(default)]
    pub failure_domain: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub a: String,
    pub b: String,
    pub bandwidth_bytes_per_second: u64,
    #[serde(default)]
    pub latency_micros: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub id: String,
    pub size_bytes: u64,
    #[serde(default = "one")]
    pub replicas: usize,
    #[serde(default)]
    pub communicate_bytes_per_second: u64,
    #[serde(default)]
    pub allowed_devices: Vec<String>,
    #[serde(default = "one")]
    pub min_failure_domains: usize,
}

fn one() -> usize {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    #[serde(default)]
    pub connected_replicas: bool,
    #[serde(default)]
    pub min_free_bytes: u64,
    #[serde(default)]
    pub colocate: Vec<Vec<String>>,
    #[serde(default)]
    pub separate: Vec<Vec<String>>,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub max_search_nodes: Option<usize>,
    #[serde(default)]
    pub communication_cost: CommunicationCost,
    #[serde(default = "default_true")]
    pub enforce_link_bandwidth: bool,
}

impl Default for Constraints {
    fn default() -> Self {
        Self {
            connected_replicas: false,
            min_free_bytes: 0,
            colocate: Vec::new(),
            separate: Vec::new(),
            seed: 0,
            max_search_nodes: None,
            communication_cost: CommunicationCost::default(),
            enforce_link_bandwidth: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommunicationCost {
    #[serde(default = "default_bandwidth_cost_scale")]
    pub bandwidth_cost_scale: u64,
    #[serde(default = "one_u64")]
    pub latency_cost_weight: u64,
}

impl Default for CommunicationCost {
    fn default() -> Self {
        Self {
            bandwidth_cost_scale: default_bandwidth_cost_scale(),
            latency_cost_weight: 1,
        }
    }
}

fn default_bandwidth_cost_scale() -> u64 {
    1_000_000_000_000
}

fn one_u64() -> u64 {
    1
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceUse {
    pub device: String,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub headroom_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Placement {
    pub shard: String,
    pub primary_device: String,
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FailureDomainCoverage {
    pub shard: String,
    pub required_failure_domains: usize,
    pub covered_failure_domains: Vec<Option<String>>,
    pub tolerated_domain_failures: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LinkUse {
    pub a: String,
    pub b: String,
    pub traffic_bytes_per_second: u128,
    pub bandwidth_bytes_per_second: u64,
    pub utilization_basis_points: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyResult {
    pub strategy: String,
    pub feasible: bool,
    pub search_complete: bool,
    pub search_nodes: usize,
    pub placements: Vec<Placement>,
    pub devices: Vec<DeviceUse>,
    pub failure_domain_coverage: Vec<FailureDomainCoverage>,
    pub estimated_inter_node_traffic_bytes_per_second: u128,
    pub estimated_communication_cost: u128,
    pub links: Vec<LinkUse>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Comparison {
    pub strategies: Vec<StrategyResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerError(pub String);
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlannerError {}
fn err(s: impl Into<String>) -> PlannerError {
    PlannerError(s.into())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FailureDomain {
    Named(String),
    Unspecified,
}

impl FailureDomain {
    fn label(&self) -> Option<String> {
        match self {
            Self::Named(name) => Some(name.clone()),
            Self::Unspecified => None,
        }
    }
}

fn failure_domain(device: &Device) -> FailureDomain {
    device
        .failure_domain
        .as_ref()
        .map(|name| FailureDomain::Named(name.clone()))
        .unwrap_or(FailureDomain::Unspecified)
}

pub fn validate(input: &Input) -> Result<(), PlannerError> {
    if input.devices.is_empty() || input.devices.len() > MAX_DEVICES {
        return Err(err(format!(
            "devices must contain 1..={MAX_DEVICES} entries"
        )));
    }
    if input.shards.is_empty() || input.shards.len() > MAX_SHARDS {
        return Err(err(format!("shards must contain 1..={MAX_SHARDS} entries")));
    }
    if input.links.len() > MAX_LINKS {
        return Err(err(format!("links exceed {MAX_LINKS}")));
    }
    if input.constraints.max_search_nodes == Some(0)
        || input
            .constraints
            .max_search_nodes
            .is_some_and(|limit| limit > MAX_SEARCH_NODES)
    {
        return Err(err(format!(
            "max_search_nodes must be in 1..={MAX_SEARCH_NODES}"
        )));
    }
    let cost = &input.constraints.communication_cost;
    if cost.bandwidth_cost_scale == 0
        || cost.bandwidth_cost_scale > MAX_BYTES
        || cost.latency_cost_weight > MAX_BYTES
    {
        return Err(err(
            "communication cost weights are outside supported bounds",
        ));
    }

    let mut devices = BTreeMap::new();
    for device in &input.devices {
        check_id(&device.id)?;
        if devices.insert(device.id.as_str(), device).is_some() {
            return Err(err(format!("duplicate device {}", device.id)));
        }
        if device.memory_bytes == 0
            || device.memory_bytes > MAX_BYTES
            || device.reserved_bytes >= device.memory_bytes
        {
            return Err(err(format!(
                "device {} memory must be positive and reservation below capacity",
                device.id
            )));
        }
        if device
            .failure_domain
            .as_ref()
            .is_some_and(|domain| check_id(domain).is_err())
        {
            return Err(err(format!(
                "device {} has an invalid failure domain",
                device.id
            )));
        }
        if device
            .reserved_bytes
            .checked_add(input.constraints.min_free_bytes)
            .filter(|available| *available < device.memory_bytes)
            .is_none()
        {
            return Err(err(format!(
                "device {} has no usable memory after reserve and headroom",
                device.id
            )));
        }
    }

    let mut links = BTreeSet::new();
    for link in &input.links {
        if link.a == link.b
            || !devices.contains_key(link.a.as_str())
            || !devices.contains_key(link.b.as_str())
        {
            return Err(err("link endpoints must be distinct known devices"));
        }
        let edge = if link.a < link.b {
            (&link.a, &link.b)
        } else {
            (&link.b, &link.a)
        };
        if !links.insert(edge) {
            return Err(err(format!("duplicate link {}-{}", link.a, link.b)));
        }
        if link.bandwidth_bytes_per_second == 0 || link.bandwidth_bytes_per_second > MAX_BYTES {
            return Err(err("link bandwidth must be in 1..=MAX_BYTES"));
        }
        if link.latency_micros > MAX_BYTES {
            return Err(err("link latency exceeds MAX_BYTES"));
        }
    }

    let mut shards = BTreeMap::new();
    let mut total = 0_u64;
    for shard in &input.shards {
        check_id(&shard.id)?;
        if shards.insert(shard.id.as_str(), shard).is_some() {
            return Err(err(format!("duplicate shard {}", shard.id)));
        }
        if shard.size_bytes == 0
            || shard.size_bytes > MAX_BYTES
            || shard.replicas == 0
            || shard.replicas > input.devices.len()
        {
            return Err(err(format!(
                "shard {} has invalid size or replica count",
                shard.id
            )));
        }
        if shard.min_failure_domains == 0 || shard.min_failure_domains > shard.replicas {
            return Err(err(format!(
                "shard {} min_failure_domains must be in 1..=replicas",
                shard.id
            )));
        }
        if shard.communicate_bytes_per_second > MAX_BYTES {
            return Err(err(format!(
                "shard {} communication rate exceeds MAX_BYTES",
                shard.id
            )));
        }
        total = total
            .checked_add(
                shard
                    .size_bytes
                    .checked_mul(shard.replicas as u64)
                    .ok_or_else(|| err("replicated shard size overflow"))?,
            )
            .ok_or_else(|| err("total replicated shard size overflow"))?;
        if total > MAX_BYTES {
            return Err(err(format!(
                "total replicated size exceeds {MAX_BYTES} bytes"
            )));
        }
        let mut allowed = BTreeSet::new();
        for id in &shard.allowed_devices {
            if !devices.contains_key(id.as_str()) || !allowed.insert(id) {
                return Err(err(format!(
                    "shard {} has unknown or duplicate allowed device",
                    shard.id
                )));
            }
        }
        if !shard.allowed_devices.is_empty() && shard.allowed_devices.len() < shard.replicas {
            return Err(err(format!(
                "shard {} has fewer allowed devices than replicas",
                shard.id
            )));
        }
    }

    for group in input
        .constraints
        .colocate
        .iter()
        .chain(input.constraints.separate.iter())
    {
        if group.len() < 2 {
            return Err(err("placement groups need at least two shard ids"));
        }
        let mut seen = BTreeSet::new();
        for id in group {
            if !shards.contains_key(id.as_str()) || !seen.insert(id) {
                return Err(err(format!(
                    "placement group contains unknown or repeated shard {id}"
                )));
            }
        }
    }
    validate_cost_bound(input)?;
    Ok(())
}

fn validate_cost_bound(input: &Input) -> Result<(), PlannerError> {
    let max_link_cost = input
        .links
        .iter()
        .map(|link| link_cost(input, link))
        .max()
        .unwrap_or(0);
    let max_path_cost = max_link_cost
        .checked_mul(input.devices.len().saturating_sub(1) as u128)
        .ok_or_else(|| err("maximum path cost exceeds supported range"))?;
    let replica_flows = input
        .shards
        .iter()
        .map(|shard| (shard.replicas - 1) as u128)
        .sum::<u128>();
    let shard_pairs = input.shards.len() as u128 * input.shards.len().saturating_sub(1) as u128 / 2;
    let max_flow_count = replica_flows + shard_pairs;
    let max_rate = input
        .shards
        .iter()
        .map(|shard| shard.communicate_bytes_per_second)
        .max()
        .unwrap_or(0) as u128;
    max_path_cost
        .checked_mul(max_rate)
        .and_then(|cost| cost.checked_mul(max_flow_count))
        .ok_or_else(|| err("maximum estimated communication cost exceeds supported range"))?;
    Ok(())
}

fn link_cost(input: &Input, link: &Link) -> u128 {
    (input.constraints.communication_cost.bandwidth_cost_scale as u128
        / link.bandwidth_bytes_per_second as u128)
        .max(1)
        + (link.latency_micros as u128)
            * input.constraints.communication_cost.latency_cost_weight as u128
}

fn check_id(id: &str) -> Result<(), PlannerError> {
    if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        Err(err(
            "ids must be nonempty, at most 128 bytes, and contain no control characters",
        ))
    } else {
        Ok(())
    }
}

pub fn compare(input: &Input) -> Result<Comparison, PlannerError> {
    validate(input)?;
    let network = Network::new(input);
    Ok(Comparison {
        strategies: ["balanced", "bandwidth", "affinity"]
            .iter()
            .map(|strategy| solve(input, &network, strategy))
            .collect(),
    })
}

#[derive(Debug, Clone)]
struct Path {
    cost: u128,
    links: Vec<usize>,
}

struct Network {
    paths: Vec<Vec<Path>>,
}

impl Network {
    fn new(input: &Input) -> Self {
        let indices = input
            .devices
            .iter()
            .enumerate()
            .map(|(index, device)| (device.id.as_str(), index))
            .collect::<BTreeMap<_, _>>();
        let mut adjacency = vec![Vec::<(usize, usize)>::new(); input.devices.len()];
        for (link_index, link) in input.links.iter().enumerate() {
            let a = indices[link.a.as_str()];
            let b = indices[link.b.as_str()];
            adjacency[a].push((b, link_index));
            adjacency[b].push((a, link_index));
        }
        for edges in &mut adjacency {
            edges.sort_by(|(left, _), (right, _)| {
                input.devices[*left].id.cmp(&input.devices[*right].id)
            });
        }

        let paths = (0..input.devices.len())
            .map(|source| shortest_paths(input, &adjacency, source))
            .collect();
        Self { paths }
    }

    fn path(&self, source: usize, destination: usize) -> &Path {
        &self.paths[source][destination]
    }
}

fn shortest_paths(input: &Input, adjacency: &[Vec<(usize, usize)>], source: usize) -> Vec<Path> {
    let count = input.devices.len();
    let mut distances = vec![u128::MAX; count];
    let mut previous = vec![None::<usize>; count];
    let mut previous_link = vec![None::<usize>; count];
    let mut done = vec![false; count];
    distances[source] = 0;

    for _ in 0..count {
        let next = (0..count)
            .filter(|index| !done[*index])
            .min_by(|left, right| {
                distances[*left]
                    .cmp(&distances[*right])
                    .then_with(|| input.devices[*left].id.cmp(&input.devices[*right].id))
            });
        let Some(node) = next else { break };
        if distances[node] == u128::MAX {
            break;
        }
        done[node] = true;
        for (neighbor, link_index) in &adjacency[node] {
            if done[*neighbor] {
                continue;
            }
            let link = &input.links[*link_index];
            let edge_cost = link_cost(input, link);
            let candidate = distances[node].saturating_add(edge_cost);
            let shorter = candidate < distances[*neighbor];
            let stable_tie = candidate == distances[*neighbor]
                && previous[*neighbor]
                    .is_none_or(|prior| input.devices[node].id < input.devices[prior].id);
            if shorter || stable_tie {
                distances[*neighbor] = candidate;
                previous[*neighbor] = Some(node);
                previous_link[*neighbor] = Some(*link_index);
            }
        }
    }

    (0..count)
        .map(|destination| {
            if distances[destination] == u128::MAX {
                return Path {
                    cost: u128::MAX,
                    links: Vec::new(),
                };
            }
            let mut links = Vec::new();
            let mut current = destination;
            while current != source {
                let Some(link) = previous_link[current] else {
                    return Path {
                        cost: u128::MAX,
                        links: Vec::new(),
                    };
                };
                links.push(link);
                current = previous[current].expect("reachable path has a predecessor");
            }
            links.reverse();
            Path {
                cost: distances[destination],
                links,
            }
        })
        .collect()
}

struct SearchState {
    nodes: usize,
    limit: usize,
    exhausted: bool,
    rejected_bandwidth: bool,
    rejected_topology: bool,
    rejected_failure_domain: bool,
}

struct ActivePlacement {
    devices: Vec<usize>,
    link_traffic_delta: Vec<u128>,
}

struct SearchFrame {
    shard_index: usize,
    candidates: Vec<usize>,
    combination_indices: Vec<usize>,
    initialized: bool,
    exhausted: bool,
    active: Option<ActivePlacement>,
}

impl SearchState {
    fn visit(&mut self) -> bool {
        if self.nodes >= self.limit {
            self.exhausted = true;
            return false;
        }
        self.nodes += 1;
        true
    }
}

fn solve(input: &Input, network: &Network, strategy: &str) -> StrategyResult {
    let mut order = (0..input.shards.len()).collect::<Vec<_>>();
    order.sort_by(|left, right| {
        input.shards[*right]
            .size_bytes
            .cmp(&input.shards[*left].size_bytes)
            .then_with(|| {
                input.shards[*right]
                    .replicas
                    .cmp(&input.shards[*left].replicas)
            })
            .then_with(|| input.shards[*left].id.cmp(&input.shards[*right].id))
    });
    let capacities = input
        .devices
        .iter()
        .map(|device| {
            device.memory_bytes - device.reserved_bytes - input.constraints.min_free_bytes
        })
        .collect::<Vec<_>>();
    let mut used = vec![0_u64; input.devices.len()];
    let mut assignments = vec![Vec::<usize>::new(); input.shards.len()];
    let mut link_traffic = vec![0_u128; input.links.len()];
    let mut state = SearchState {
        nodes: 0,
        limit: input
            .constraints
            .max_search_nodes
            .unwrap_or(MAX_SEARCH_NODES),
        exhausted: false,
        rejected_bandwidth: false,
        rejected_topology: false,
        rejected_failure_domain: false,
    };
    let found = search(
        input,
        network,
        strategy,
        &order,
        &capacities,
        &mut used,
        &mut assignments,
        &mut link_traffic,
        &mut state,
    );

    let (placements, coverage, traffic, cost, links) = if found {
        let placements = input
            .shards
            .iter()
            .enumerate()
            .map(|(index, shard)| {
                let primary_device = input.devices[*assignments[index]
                    .first()
                    .expect("placed shard has a device")]
                .id
                .clone();
                let mut device_ids = assignments[index]
                    .iter()
                    .map(|device| input.devices[*device].id.clone())
                    .collect::<Vec<_>>();
                device_ids.sort();
                Placement {
                    shard: shard.id.clone(),
                    primary_device,
                    devices: device_ids,
                }
            })
            .collect();
        let coverage = failure_domain_coverage(input, &assignments);
        let (traffic, cost) = communication_metrics(input, network, &assignments);
        let links = link_uses(input, &link_traffic);
        (placements, coverage, traffic, cost, links)
    } else {
        (Vec::new(), Vec::new(), 0, 0, Vec::new())
    };
    let diagnostics = if found {
        Vec::new()
    } else {
        diagnose(input, &capacities, network, &state)
    };
    StrategyResult {
        strategy: strategy.to_owned(),
        feasible: found,
        search_complete: !state.exhausted,
        search_nodes: state.nodes,
        placements,
        devices: input
            .devices
            .iter()
            .enumerate()
            .map(|(index, device)| DeviceUse {
                device: device.id.clone(),
                used_bytes: used[index],
                available_bytes: capacities[index],
                headroom_bytes: capacities[index] - used[index],
            })
            .collect(),
        failure_domain_coverage: coverage,
        estimated_inter_node_traffic_bytes_per_second: traffic,
        estimated_communication_cost: cost,
        links,
        diagnostics,
    }
}

// The explicit frame stack keeps the maximum supported topology off the call stack.
#[allow(clippy::too_many_arguments)]
fn search(
    input: &Input,
    network: &Network,
    strategy: &str,
    order: &[usize],
    capacities: &[u64],
    used: &mut [u64],
    assignments: &mut [Vec<usize>],
    link_traffic: &mut [u128],
    state: &mut SearchState,
) -> bool {
    let mut frames = vec![search_frame(
        input,
        network,
        strategy,
        order[0],
        capacities,
        used,
        assignments,
    )];

    while !frames.is_empty() {
        let active = frames.last_mut().and_then(|frame| frame.active.take());
        if let Some(active) = active {
            let shard_index = frames.last().expect("search frame exists").shard_index;
            rollback_placement(input, shard_index, active, used, assignments, link_traffic);
        }

        let shard_index = frames.last().expect("search frame exists").shard_index;
        let replicas = input.shards[shard_index].replicas;
        let chosen = next_combination(frames.last_mut().unwrap(), replicas);
        let Some(chosen) = chosen else {
            frames.pop();
            continue;
        };
        if !state.visit() {
            rollback_frames(input, &mut frames, used, assignments, link_traffic);
            return false;
        }

        let shard = &input.shards[shard_index];
        if chosen.iter().any(|device| {
            used[*device]
                .checked_add(shard.size_bytes)
                .filter(|total| *total <= capacities[*device])
                .is_none()
        }) {
            continue;
        }
        if !constraints_hold(input, network, shard_index, &chosen, assignments, state) {
            continue;
        }
        let Some(delta) =
            placement_traffic_delta(input, network, shard_index, &chosen, assignments)
        else {
            state.rejected_topology = true;
            continue;
        };
        if input.constraints.enforce_link_bandwidth
            && input.links.iter().enumerate().any(|(index, link)| {
                link_traffic[index].saturating_add(delta[index])
                    > link.bandwidth_bytes_per_second as u128
            })
        {
            state.rejected_bandwidth = true;
            continue;
        }

        for device in chosen.iter().copied() {
            used[device] += shard.size_bytes;
        }
        assignments[shard_index] = chosen.clone();
        for (current, added) in link_traffic.iter_mut().zip(&delta) {
            *current = current.saturating_add(*added);
        }
        frames.last_mut().unwrap().active = Some(ActivePlacement {
            devices: chosen,
            link_traffic_delta: delta,
        });

        if frames.len() == order.len() {
            return true;
        }
        let next_shard = order[frames.len()];
        frames.push(search_frame(
            input,
            network,
            strategy,
            next_shard,
            capacities,
            used,
            assignments,
        ));
    }
    false
}

fn search_frame(
    input: &Input,
    network: &Network,
    strategy: &str,
    shard_index: usize,
    capacities: &[u64],
    used: &[u64],
    assignments: &[Vec<usize>],
) -> SearchFrame {
    let shard = &input.shards[shard_index];
    let mut candidates = (0..input.devices.len())
        .filter(|device| {
            shard.allowed_devices.is_empty()
                || shard.allowed_devices.contains(&input.devices[*device].id)
        })
        .collect::<Vec<_>>();
    let score = |device: usize| {
        let communication = affinity_penalty(input, network, shard_index, device, assignments);
        let load = ((used[device] as u128 + shard.size_bytes as u128) * 1_000_000)
            / capacities[device] as u128;
        let tie = seeded_rank(input.constraints.seed, &shard.id, &input.devices[device].id);
        match strategy {
            "bandwidth" => (communication, load, tie),
            "affinity" => (
                communication.saturating_mul(1024).saturating_add(load),
                load,
                tie,
            ),
            _ => (load, communication, tie),
        }
    };
    candidates.sort_by_key(|device| score(*device));
    SearchFrame {
        shard_index,
        candidates,
        combination_indices: Vec::new(),
        initialized: false,
        exhausted: false,
        active: None,
    }
}

fn next_combination(frame: &mut SearchFrame, count: usize) -> Option<Vec<usize>> {
    if frame.exhausted || count > frame.candidates.len() {
        frame.exhausted = true;
        return None;
    }
    if !frame.initialized {
        frame.combination_indices = (0..count).collect();
        frame.initialized = true;
    } else {
        let mut position = count;
        let mut advanced = false;
        while position > 0 {
            position -= 1;
            let max_index = frame.candidates.len() - count + position;
            if frame.combination_indices[position] < max_index {
                frame.combination_indices[position] += 1;
                for next in position + 1..count {
                    frame.combination_indices[next] = frame.combination_indices[next - 1] + 1;
                }
                advanced = true;
                break;
            }
        }
        if !advanced {
            frame.exhausted = true;
            return None;
        }
    }
    Some(
        frame
            .combination_indices
            .iter()
            .map(|index| frame.candidates[*index])
            .collect(),
    )
}

fn rollback_placement(
    input: &Input,
    shard_index: usize,
    active: ActivePlacement,
    used: &mut [u64],
    assignments: &mut [Vec<usize>],
    link_traffic: &mut [u128],
) {
    let size = input.shards[shard_index].size_bytes;
    for device in active.devices {
        used[device] -= size;
    }
    assignments[shard_index].clear();
    for (current, added) in link_traffic.iter_mut().zip(active.link_traffic_delta) {
        *current -= added;
    }
}

fn rollback_frames(
    input: &Input,
    frames: &mut [SearchFrame],
    used: &mut [u64],
    assignments: &mut [Vec<usize>],
    link_traffic: &mut [u128],
) {
    for frame in frames.iter_mut().rev() {
        if let Some(active) = frame.active.take() {
            rollback_placement(
                input,
                frame.shard_index,
                active,
                used,
                assignments,
                link_traffic,
            );
        }
    }
}

fn seeded_rank(seed: u64, shard: &str, device: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64 ^ seed;
    for byte in shard.bytes().chain([0xff]).chain(device.bytes()) {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}

fn affinity_penalty(
    input: &Input,
    network: &Network,
    shard_index: usize,
    device: usize,
    assignments: &[Vec<usize>],
) -> u128 {
    let shard = &input.shards[shard_index];
    assignments
        .iter()
        .enumerate()
        .filter_map(|(index, placed)| {
            let primary = *placed.first()?;
            let traffic = shard
                .communicate_bytes_per_second
                .max(input.shards[index].communicate_bytes_per_second)
                as u128;
            Some(traffic.saturating_mul(network.path(device, primary).cost))
        })
        .fold(0_u128, u128::saturating_add)
}

fn constraints_hold(
    input: &Input,
    network: &Network,
    shard_index: usize,
    chosen: &[usize],
    assignments: &[Vec<usize>],
    state: &mut SearchState,
) -> bool {
    let shard = &input.shards[shard_index];
    let domains = chosen
        .iter()
        .map(|device| failure_domain(&input.devices[*device]))
        .collect::<BTreeSet<_>>();
    if domains.len() < shard.min_failure_domains {
        state.rejected_failure_domain = true;
        return false;
    }
    let id = &shard.id;
    for group in &input.constraints.colocate {
        if group.contains(id) {
            for other in group {
                if other != id {
                    let assigned = &assignments[shard_index_by_id(input, other)];
                    if !assigned.is_empty()
                        && (assigned.len() != chosen.len()
                            || assigned.iter().any(|device| !chosen.contains(device)))
                    {
                        return false;
                    }
                }
            }
        }
    }
    for group in &input.constraints.separate {
        if group.contains(id) {
            for other in group {
                if other != id {
                    let assigned = &assignments[shard_index_by_id(input, other)];
                    if assigned.iter().any(|device| chosen.contains(device)) {
                        return false;
                    }
                }
            }
        }
    }
    if input.constraints.connected_replicas
        && chosen.iter().any(|device| {
            chosen
                .iter()
                .any(|other| network.path(*device, *other).cost == u128::MAX)
        })
    {
        state.rejected_topology = true;
        return false;
    }
    true
}

fn shard_index_by_id(input: &Input, id: &str) -> usize {
    input
        .shards
        .iter()
        .position(|shard| shard.id == id)
        .expect("placement groups are validated")
}

fn placement_traffic_delta(
    input: &Input,
    network: &Network,
    shard_index: usize,
    chosen: &[usize],
    assignments: &[Vec<usize>],
) -> Option<Vec<u128>> {
    let mut delta = vec![0_u128; input.links.len()];
    let mut add_flow = |source: usize, destination: usize, rate: u64| {
        if rate == 0 || source == destination {
            return true;
        }
        let path = network.path(source, destination);
        if path.cost == u128::MAX {
            return false;
        }
        for link in &path.links {
            delta[*link] = delta[*link].saturating_add(rate as u128);
        }
        true
    };
    let shard = &input.shards[shard_index];
    for replica in chosen.iter().skip(1) {
        if !add_flow(chosen[0], *replica, shard.communicate_bytes_per_second) {
            return None;
        }
    }
    for (other_index, other_assignment) in assignments.iter().enumerate() {
        if let Some(other_primary) = other_assignment.first() {
            let rate = shard
                .communicate_bytes_per_second
                .max(input.shards[other_index].communicate_bytes_per_second);
            if !add_flow(chosen[0], *other_primary, rate) {
                return None;
            }
        }
    }
    Some(delta)
}

fn communication_metrics(
    input: &Input,
    network: &Network,
    assignments: &[Vec<usize>],
) -> (u128, u128) {
    let mut traffic_by_link = vec![0_u128; input.links.len()];
    let mut cost = 0_u128;
    for (index, shard) in input.shards.iter().enumerate() {
        let placement = &assignments[index];
        for replica in placement.iter().skip(1) {
            add_flow_metrics(
                network,
                placement[0],
                *replica,
                shard.communicate_bytes_per_second,
                &mut traffic_by_link,
                &mut cost,
            );
        }
        for other_index in index + 1..input.shards.len() {
            let Some(other_primary) = assignments[other_index].first() else {
                continue;
            };
            let rate = shard
                .communicate_bytes_per_second
                .max(input.shards[other_index].communicate_bytes_per_second);
            add_flow_metrics(
                network,
                placement[0],
                *other_primary,
                rate,
                &mut traffic_by_link,
                &mut cost,
            );
        }
    }
    let total_traffic = traffic_by_link
        .iter()
        .copied()
        .fold(0_u128, u128::saturating_add);
    (total_traffic, cost)
}

fn add_flow_metrics(
    network: &Network,
    source: usize,
    destination: usize,
    rate: u64,
    traffic_by_link: &mut [u128],
    cost: &mut u128,
) {
    if rate == 0 || source == destination {
        return;
    }
    let path = network.path(source, destination);
    for link in &path.links {
        traffic_by_link[*link] = traffic_by_link[*link].saturating_add(rate as u128);
    }
    *cost = cost.saturating_add((rate as u128).saturating_mul(path.cost));
}

fn failure_domain_coverage(
    input: &Input,
    assignments: &[Vec<usize>],
) -> Vec<FailureDomainCoverage> {
    input
        .shards
        .iter()
        .enumerate()
        .map(|(index, shard)| {
            let mut domains = assignments[index]
                .iter()
                .map(|device| failure_domain(&input.devices[*device]))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|domain| domain.label())
                .collect::<Vec<_>>();
            domains.sort();
            FailureDomainCoverage {
                shard: shard.id.clone(),
                required_failure_domains: shard.min_failure_domains,
                tolerated_domain_failures: domains.len().saturating_sub(shard.min_failure_domains),
                covered_failure_domains: domains,
            }
        })
        .collect()
}

fn link_uses(input: &Input, traffic_by_link: &[u128]) -> Vec<LinkUse> {
    input
        .links
        .iter()
        .enumerate()
        .map(|(index, link)| LinkUse {
            a: link.a.clone(),
            b: link.b.clone(),
            traffic_bytes_per_second: traffic_by_link[index],
            bandwidth_bytes_per_second: link.bandwidth_bytes_per_second,
            utilization_basis_points: traffic_by_link[index].saturating_mul(10_000)
                / link.bandwidth_bytes_per_second as u128,
        })
        .collect()
}

fn diagnose(
    input: &Input,
    capacities: &[u64],
    network: &Network,
    state: &SearchState,
) -> Vec<Diagnostic> {
    if state.exhausted {
        return vec![Diagnostic {
            kind: "search_limit".into(),
            message: format!(
                "search reached the configured limit of {} branch visits; infeasibility was not proven",
                state.limit
            ),
        }];
    }
    let mut diagnostics = Vec::new();
    for shard in &input.shards {
        let eligible = (0..input.devices.len())
            .filter(|device| {
                shard.allowed_devices.is_empty()
                    || shard.allowed_devices.contains(&input.devices[*device].id)
            })
            .collect::<Vec<_>>();
        if eligible.len() < shard.replicas {
            diagnostics.push(Diagnostic {
                kind: "replication".into(),
                message: format!(
                    "shard {} needs {} replicas but only {} devices are allowed",
                    shard.id,
                    shard.replicas,
                    eligible.len()
                ),
            });
            continue;
        }
        let fitting = eligible
            .iter()
            .copied()
            .filter(|device| capacities[*device] >= shard.size_bytes)
            .collect::<Vec<_>>();
        if fitting.len() < shard.replicas {
            diagnostics.push(Diagnostic {
                kind: "capacity".into(),
                message: format!(
                    "shard {} needs {} copies of {} bytes but only {} eligible devices can fit one copy",
                    shard.id,
                    shard.replicas,
                    shard.size_bytes,
                    fitting.len()
                ),
            });
        }
        let domains = fitting
            .iter()
            .map(|device| failure_domain(&input.devices[*device]))
            .collect::<BTreeSet<_>>();
        if domains.len() < shard.min_failure_domains {
            diagnostics.push(Diagnostic {
                kind: "failure_domain".into(),
                message: format!(
                    "shard {} requires {} distinct failure domains but only {} eligible domains have enough memory",
                    shard.id,
                    shard.min_failure_domains,
                    domains.len()
                ),
            });
        }
        if input.constraints.connected_replicas
            && largest_connected_subset(network, &fitting) < shard.replicas
        {
            diagnostics.push(Diagnostic {
                kind: "topology".into(),
                message: format!(
                    "shard {} replicas must share a connected topology component",
                    shard.id
                ),
            });
        }
    }
    if state.rejected_failure_domain
        && !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "failure_domain")
    {
        diagnostics.push(Diagnostic {
            kind: "failure_domain".into(),
            message: "replica assignments cannot satisfy the requested failure-domain coverage"
                .into(),
        });
    }
    if state.rejected_topology
        && !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "topology")
    {
        diagnostics.push(Diagnostic {
            kind: "topology".into(),
            message: "required replica or communication traffic crosses disconnected devices"
                .into(),
        });
    }
    if state.rejected_bandwidth {
        diagnostics.push(Diagnostic {
            kind: "bandwidth".into(),
            message: "estimated inter-node traffic exceeds one or more link bandwidths; add bandwidth, reduce communication rates, or change placement constraints".into(),
        });
    }
    for group in &input.constraints.separate {
        let replicas = group
            .iter()
            .map(|id| input.shards[shard_index_by_id(input, id)].replicas)
            .sum::<usize>();
        if replicas > input.devices.len() {
            diagnostics.push(Diagnostic {
                kind: "replication".into(),
                message: format!(
                    "separate group {group:?} needs {replicas} distinct device placements but only {} devices are available",
                    input.devices.len()
                ),
            });
        }
    }
    if diagnostics.is_empty() {
        diagnostics.push(Diagnostic {
            kind: "constraints".into(),
            message: "combined capacity, bandwidth, allowed-device, replica, or placement-group constraints have no feasible assignment".into(),
        });
    }
    diagnostics
}

fn largest_connected_subset(network: &Network, devices: &[usize]) -> usize {
    devices
        .iter()
        .map(|device| {
            devices
                .iter()
                .filter(|other| network.path(*device, **other).cost != u128::MAX)
                .count()
        })
        .max()
        .unwrap_or(0)
}
