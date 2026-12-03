use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const BYTES_PER_GIB: f64 = 1_073_741_824.0;
const DEFAULT_MAX_SEARCH_STATES: usize = 100_000;
const DEFAULT_ALTERNATIVES: usize = 5;
const MAX_ALTERNATIVES: usize = 1_000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub model: Model,
    pub failure_domains: Vec<FailureDomain>,
    pub nodes: Vec<Node>,
    pub accelerators: Vec<Accelerator>,
    #[serde(default)]
    pub network_links: Vec<NetworkLink>,
    #[serde(default)]
    pub constraints: Constraints,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub replicas: usize,
    pub weights_bytes: u64,
    pub kv_cache_bytes_per_replica: u64,
    pub runtime_overhead_bytes_per_replica: u64,
    pub sync_bytes_per_second_per_replica_pair: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureDomain {
    pub id: String,
    pub level: DomainLevel,
    #[serde(default)]
    pub parent_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum DomainLevel {
    Node,
    Rack,
    Zone,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub failure_domain_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accelerator {
    pub id: String,
    pub accelerator_type: String,
    pub node_id: String,
    pub memory_bytes: u64,
    pub reserved_bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkLink {
    pub from_node: String,
    pub to_node: String,
    pub bandwidth_bytes_per_sec: u64,
    pub cost_per_gib: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    #[serde(default)]
    pub separation: Option<SeparationConstraint>,
    #[serde(default = "default_max_search_states")]
    pub max_search_states: usize,
    #[serde(default = "default_alternatives")]
    pub alternatives: usize,
}

impl Default for Constraints {
    fn default() -> Self {
        Self {
            separation: None,
            max_search_states: DEFAULT_MAX_SEARCH_STATES,
            alternatives: DEFAULT_ALTERNATIVES,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeparationConstraint {
    pub level: DomainLevel,
    pub max_replicas_per_domain: usize,
}

fn default_max_search_states() -> usize {
    DEFAULT_MAX_SEARCH_STATES
}

fn default_alternatives() -> usize {
    DEFAULT_ALTERNATIVES
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Plan {
    pub model_id: String,
    pub feasible: bool,
    pub replica_memory_required_bytes: u64,
    pub selected: Option<Layout>,
    pub ranked_alternatives: Vec<Layout>,
    pub rejected_constraints: Vec<RejectedConstraint>,
    pub search: SearchSummary,
    pub ranking: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Layout {
    pub rank: usize,
    pub placements: Vec<Placement>,
    pub replicas_by_node: BTreeMap<String, usize>,
    pub metrics: LayoutMetrics,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Placement {
    pub replica: usize,
    pub node_id: String,
    pub accelerator_id: String,
    pub accelerator_type: String,
    pub accelerator_available_memory_bytes: u64,
    pub replica_memory_required_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct LayoutMetrics {
    pub balance_score: f64,
    pub distinct_node_domains: usize,
    pub distinct_rack_domains: usize,
    pub distinct_zone_domains: usize,
    pub cross_node_traffic_bytes_per_second: u64,
    pub estimated_transfer_cost_per_second: f64,
    pub estimated_transfer_seconds_per_second: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RejectedConstraint {
    pub code: String,
    pub count: usize,
    pub examples: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SearchSummary {
    pub states_explored: usize,
    pub complete_layouts_examined: usize,
    pub failure_domain_pruned_branches: usize,
    pub network_rejected_layouts: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
struct Device {
    id: String,
    accelerator_type: String,
    node_id: String,
    available_memory_bytes: u64,
    rack_id: String,
    zone_id: String,
}

#[derive(Clone, Copy, Debug)]
struct Route {
    cost_per_gib: f64,
    bandwidth_bytes_per_sec: u64,
}

#[derive(Clone, Debug)]
struct CandidateLayout {
    placements: Vec<Placement>,
    replicas_by_node: BTreeMap<String, usize>,
    metrics: LayoutMetrics,
    lexical_key: Vec<(String, String)>,
}

struct Search<'a> {
    input: &'a Input,
    devices: &'a [Device],
    routes: &'a BTreeMap<(String, String), Route>,
    replica_memory_bytes: u64,
    max_states: usize,
    keep_count: usize,
    states_explored: usize,
    complete_layouts_examined: usize,
    failure_domain_pruned_branches: usize,
    network_rejected_layouts: usize,
    domain_examples: BTreeSet<String>,
    network_examples: BTreeSet<String>,
    truncated: bool,
    best_layouts: Vec<CandidateLayout>,
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        require_id("model.id", &self.model.id)?;
        if self.model.replicas == 0 {
            return Err("model.replicas must be positive".into());
        }
        if self.model.weights_bytes == 0 {
            return Err("model.weights_bytes must be positive".into());
        }
        self.model
            .weights_bytes
            .checked_add(self.model.kv_cache_bytes_per_replica)
            .and_then(|bytes| bytes.checked_add(self.model.runtime_overhead_bytes_per_replica))
            .ok_or("replica memory requirement overflows u64")?;

        if self.nodes.is_empty() {
            return Err("nodes must contain at least one node".into());
        }
        if self.accelerators.is_empty() {
            return Err("accelerators must contain at least one accelerator".into());
        }
        if self.constraints.max_search_states == 0 {
            return Err("constraints.max_search_states must be positive".into());
        }
        if self.constraints.alternatives > MAX_ALTERNATIVES {
            return Err(format!(
                "constraints.alternatives must not exceed {MAX_ALTERNATIVES}"
            ));
        }
        if let Some(separation) = &self.constraints.separation {
            if separation.max_replicas_per_domain == 0 {
                return Err("separation.max_replicas_per_domain must be positive".into());
            }
        }

        let mut domains = BTreeMap::new();
        for domain in &self.failure_domains {
            require_id("failure_domain.id", &domain.id)?;
            if domains.insert(domain.id.as_str(), domain).is_some() {
                return Err(format!("duplicate failure domain id {:?}", domain.id));
            }
        }
        if domains.is_empty() {
            return Err("failure_domains must contain at least one rack and zone".into());
        }
        for domain in &self.failure_domains {
            match domain.level {
                DomainLevel::Zone if domain.parent_id.is_some() => {
                    return Err(format!("zone {:?} must not have a parent", domain.id));
                }
                DomainLevel::Rack => {
                    let parent_id = domain.parent_id.as_deref().ok_or_else(|| {
                        format!("rack {:?} must reference a zone parent_id", domain.id)
                    })?;
                    let parent = domains.get(parent_id).ok_or_else(|| {
                        format!(
                            "rack {:?} references unknown parent domain {parent_id:?}",
                            domain.id
                        )
                    })?;
                    if parent.level != DomainLevel::Zone {
                        return Err(format!("rack {:?} parent must be a zone", domain.id));
                    }
                }
                DomainLevel::Node => {
                    return Err(format!(
                        "failure domain {:?} has level node; node domains are defined by node ids",
                        domain.id
                    ));
                }
                DomainLevel::Zone => {}
            }
        }

        let mut nodes = BTreeMap::new();
        for node in &self.nodes {
            require_id("node.id", &node.id)?;
            if nodes.insert(node.id.as_str(), node).is_some() {
                return Err(format!("duplicate node id {:?}", node.id));
            }
            let domain = domains
                .get(node.failure_domain_id.as_str())
                .ok_or_else(|| {
                    format!(
                        "node {:?} references unknown failure domain {:?}",
                        node.id, node.failure_domain_id
                    )
                })?;
            if domain.level != DomainLevel::Rack {
                return Err(format!(
                    "node {:?} failure_domain_id must reference a rack",
                    node.id
                ));
            }
        }

        let mut accelerator_ids = BTreeSet::new();
        for accelerator in &self.accelerators {
            require_id("accelerator.id", &accelerator.id)?;
            require_id(
                "accelerator.accelerator_type",
                &accelerator.accelerator_type,
            )?;
            if !accelerator_ids.insert(accelerator.id.as_str()) {
                return Err(format!("duplicate accelerator id {:?}", accelerator.id));
            }
            if !nodes.contains_key(accelerator.node_id.as_str()) {
                return Err(format!(
                    "accelerator {:?} references unknown node {:?}",
                    accelerator.id, accelerator.node_id
                ));
            }
            if accelerator.memory_bytes == 0 {
                return Err(format!(
                    "accelerator {:?} memory_bytes must be positive",
                    accelerator.id
                ));
            }
            if accelerator.reserved_bytes > accelerator.memory_bytes {
                return Err(format!(
                    "accelerator {:?} reserved_bytes exceeds memory_bytes",
                    accelerator.id
                ));
            }
        }

        let mut link_pairs = BTreeSet::new();
        for link in &self.network_links {
            if !nodes.contains_key(link.from_node.as_str()) {
                return Err(format!(
                    "network link references unknown node {:?}",
                    link.from_node
                ));
            }
            if !nodes.contains_key(link.to_node.as_str()) {
                return Err(format!(
                    "network link references unknown node {:?}",
                    link.to_node
                ));
            }
            if link.from_node == link.to_node {
                return Err("network links must connect two different nodes".into());
            }
            if link.bandwidth_bytes_per_sec == 0 {
                return Err("network link bandwidth_bytes_per_sec must be positive".into());
            }
            if !link.cost_per_gib.is_finite() || link.cost_per_gib < 0.0 {
                return Err("network link cost_per_gib must be finite and nonnegative".into());
            }
            let pair = ordered_pair(&link.from_node, &link.to_node);
            if !link_pairs.insert(pair) {
                return Err(format!(
                    "duplicate network link between {:?} and {:?}",
                    link.from_node, link.to_node
                ));
            }
        }
        Ok(())
    }
}

pub fn plan(input: &Input) -> Result<Plan, String> {
    input.validate()?;
    let replica_memory_bytes = input
        .model
        .weights_bytes
        .checked_add(input.model.kv_cache_bytes_per_replica)
        .and_then(|bytes| bytes.checked_add(input.model.runtime_overhead_bytes_per_replica))
        .ok_or("replica memory requirement overflows u64")?;
    let domain_map = input
        .failure_domains
        .iter()
        .map(|domain| (domain.id.as_str(), domain))
        .collect::<BTreeMap<_, _>>();
    let node_map = input
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect::<BTreeMap<_, _>>();

    let mut devices = Vec::new();
    let mut undersized = Vec::new();
    for accelerator in &input.accelerators {
        let available = accelerator.memory_bytes - accelerator.reserved_bytes;
        if available < replica_memory_bytes {
            undersized.push(format!(
                "accelerator {} on {} has {} bytes available after {} reserved; replica requires {}",
                accelerator.id,
                accelerator.node_id,
                available,
                accelerator.reserved_bytes,
                replica_memory_bytes
            ));
            continue;
        }
        let node = node_map[accelerator.node_id.as_str()];
        let rack = domain_map[node.failure_domain_id.as_str()];
        let zone_id = rack
            .parent_id
            .as_deref()
            .ok_or_else(|| format!("rack {:?} has no zone parent after validation", rack.id))?;
        devices.push(Device {
            id: accelerator.id.clone(),
            accelerator_type: accelerator.accelerator_type.clone(),
            node_id: accelerator.node_id.clone(),
            available_memory_bytes: available,
            rack_id: rack.id.clone(),
            zone_id: zone_id.to_string(),
        });
    }
    devices.sort_by(|left, right| left.id.cmp(&right.id));

    let mut rejected_constraints = Vec::new();
    if !undersized.is_empty() {
        rejected_constraints.push(RejectedConstraint {
            code: "insufficient_accelerator_memory".into(),
            count: undersized.len(),
            examples: undersized.into_iter().take(5).collect(),
        });
    }
    if devices.len() < input.model.replicas {
        rejected_constraints.push(RejectedConstraint {
            code: "insufficient_eligible_accelerators".into(),
            count: input.model.replicas - devices.len(),
            examples: vec![format!(
                "{} replicas require distinct accelerators, but only {} have enough unreserved memory",
                input.model.replicas,
                devices.len()
            )],
        });
        return Ok(Plan {
            model_id: input.model.id.clone(),
            feasible: false,
            replica_memory_required_bytes: replica_memory_bytes,
            selected: None,
            ranked_alternatives: Vec::new(),
            rejected_constraints,
            search: SearchSummary {
                states_explored: 0,
                complete_layouts_examined: 0,
                failure_domain_pruned_branches: 0,
                network_rejected_layouts: 0,
                truncated: false,
            },
            ranking: ranking_description(),
        });
    }

    let routes = all_routes(input);
    let keep_count = input.constraints.alternatives.saturating_add(1);
    let mut search = Search {
        input,
        devices: &devices,
        routes: &routes,
        replica_memory_bytes,
        max_states: input.constraints.max_search_states,
        keep_count,
        states_explored: 0,
        complete_layouts_examined: 0,
        failure_domain_pruned_branches: 0,
        network_rejected_layouts: 0,
        domain_examples: BTreeSet::new(),
        network_examples: BTreeSet::new(),
        truncated: false,
        best_layouts: Vec::new(),
    };
    let mut selected = Vec::with_capacity(input.model.replicas);
    let mut domain_counts = BTreeMap::<String, usize>::new();
    let _ = search.explore(0, &mut selected, &mut domain_counts);

    if search.failure_domain_pruned_branches > 0 {
        rejected_constraints.push(RejectedConstraint {
            code: "failure_domain_separation".into(),
            count: search.failure_domain_pruned_branches,
            examples: search.domain_examples.iter().take(5).cloned().collect(),
        });
    }
    if search.network_rejected_layouts > 0 {
        rejected_constraints.push(RejectedConstraint {
            code: "network_path_unavailable".into(),
            count: search.network_rejected_layouts,
            examples: search.network_examples.iter().take(5).cloned().collect(),
        });
    }
    if search.truncated {
        rejected_constraints.push(RejectedConstraint {
            code: "search_limit_reached".into(),
            count: 1,
            examples: vec![format!(
                "search stopped after {} recursive states; ranked layouts are best found so far",
                search.max_states
            )],
        });
    }
    if search.best_layouts.is_empty() && rejected_constraints.is_empty() {
        rejected_constraints.push(RejectedConstraint {
            code: "no_layout_found".into(),
            count: 1,
            examples: vec!["no complete layout satisfied the configured constraints".into()],
        });
    }

    let best = search.best_layouts;
    let mut ranked = best
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| to_layout(candidate, index + 1))
        .collect::<Vec<_>>();
    let selected = if ranked.is_empty() {
        None
    } else {
        Some(ranked.remove(0))
    };
    let search_summary = SearchSummary {
        states_explored: search.states_explored,
        complete_layouts_examined: search.complete_layouts_examined,
        failure_domain_pruned_branches: search.failure_domain_pruned_branches,
        network_rejected_layouts: search.network_rejected_layouts,
        truncated: search.truncated,
    };
    Ok(Plan {
        model_id: input.model.id.clone(),
        feasible: selected.is_some(),
        replica_memory_required_bytes: replica_memory_bytes,
        selected,
        ranked_alternatives: ranked,
        rejected_constraints,
        search: search_summary,
        ranking: ranking_description(),
    })
}

impl Search<'_> {
    fn explore(
        &mut self,
        start: usize,
        selected: &mut Vec<usize>,
        domain_counts: &mut BTreeMap<String, usize>,
    ) -> bool {
        if self.states_explored >= self.max_states {
            self.truncated = true;
            return false;
        }
        self.states_explored += 1;
        if selected.len() == self.input.model.replicas {
            self.complete_layouts_examined += 1;
            return self.score_selected(selected);
        }
        let remaining = self.input.model.replicas - selected.len();
        if self.devices.len().saturating_sub(start) < remaining {
            return true;
        }
        let last_start = self.devices.len() - remaining;
        for index in start..=last_start {
            let device = &self.devices[index];
            let domain_key = self
                .input
                .constraints
                .separation
                .as_ref()
                .map(|separation| domain_key(device, separation.level));
            if let (Some(separation), Some(key)) =
                (&self.input.constraints.separation, domain_key.as_ref())
            {
                let count = domain_counts.get(key).copied().unwrap_or(0);
                if count >= separation.max_replicas_per_domain {
                    self.failure_domain_pruned_branches += 1;
                    self.domain_examples.insert(format!(
                        "level {:?} allows at most {} replicas in domain {}; accelerator {} was skipped",
                        separation.level, separation.max_replicas_per_domain, key, device.id
                    ));
                    continue;
                }
                *domain_counts.entry(key.clone()).or_default() += 1;
            }
            selected.push(index);
            let keep_going = self.explore(index + 1, selected, domain_counts);
            selected.pop();
            if let Some(key) = domain_key {
                if let Some(count) = domain_counts.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        domain_counts.remove(&key);
                    }
                }
            }
            if !keep_going {
                return false;
            }
        }
        true
    }

    fn score_selected(&mut self, selected: &[usize]) -> bool {
        let chosen = selected
            .iter()
            .map(|index| &self.devices[*index])
            .collect::<Vec<_>>();
        let mut cross_node_pairs = 0u64;
        let mut transfer_cost = 0.0;
        let mut transfer_seconds = 0.0;
        for left in 0..chosen.len() {
            for right in (left + 1)..chosen.len() {
                let first = chosen[left];
                let second = chosen[right];
                if first.node_id == second.node_id
                    || self.input.model.sync_bytes_per_second_per_replica_pair == 0
                {
                    continue;
                }
                let Some(pair_count) = cross_node_pairs.checked_add(1) else {
                    self.network_rejected_layouts += 1;
                    self.network_examples
                        .insert("cross-node replica-pair count overflowed u64".into());
                    return true;
                };
                cross_node_pairs = pair_count;
                let route_key = if first.node_id < second.node_id {
                    (first.node_id.clone(), second.node_id.clone())
                } else {
                    (second.node_id.clone(), first.node_id.clone())
                };
                let Some(route) = self.routes.get(&route_key) else {
                    self.network_rejected_layouts += 1;
                    self.network_examples.insert(format!(
                        "no network route between nodes {} and {}",
                        first.node_id, second.node_id
                    ));
                    return true;
                };
                let bytes_per_second =
                    self.input.model.sync_bytes_per_second_per_replica_pair as f64;
                transfer_cost += bytes_per_second / BYTES_PER_GIB * route.cost_per_gib;
                transfer_seconds += bytes_per_second / route.bandwidth_bytes_per_sec as f64;
            }
        }
        let Some(cross_node_traffic) = self
            .input
            .model
            .sync_bytes_per_second_per_replica_pair
            .checked_mul(cross_node_pairs)
        else {
            self.network_rejected_layouts += 1;
            self.network_examples
                .insert("cross-node traffic estimate overflowed u64".into());
            return true;
        };
        if !transfer_cost.is_finite() || !transfer_seconds.is_finite() {
            self.network_rejected_layouts += 1;
            self.network_examples
                .insert("network cost estimate overflowed finite range".into());
            return true;
        }

        let mut replicas_by_node = BTreeMap::new();
        let mut racks = BTreeSet::new();
        let mut zones = BTreeSet::new();
        let mut node_domains = BTreeSet::new();
        let mut placements = Vec::with_capacity(chosen.len());
        let mut lexical_key = Vec::with_capacity(chosen.len());
        for (replica, device) in chosen.iter().enumerate() {
            *replicas_by_node.entry(device.node_id.clone()).or_default() += 1;
            node_domains.insert(device.node_id.clone());
            racks.insert(device.rack_id.clone());
            zones.insert(device.zone_id.clone());
            placements.push(Placement {
                replica: replica + 1,
                node_id: device.node_id.clone(),
                accelerator_id: device.id.clone(),
                accelerator_type: device.accelerator_type.clone(),
                accelerator_available_memory_bytes: device.available_memory_bytes,
                replica_memory_required_bytes: self.replica_memory_bytes,
            });
            lexical_key.push((device.node_id.clone(), device.id.clone()));
        }
        let squared_counts = replicas_by_node
            .values()
            .map(|count| count * count)
            .sum::<usize>() as f64;
        let replica_count = self.input.model.replicas as f64;
        let metrics = LayoutMetrics {
            balance_score: 1.0 - squared_counts / (replica_count * replica_count),
            distinct_node_domains: node_domains.len(),
            distinct_rack_domains: racks.len(),
            distinct_zone_domains: zones.len(),
            cross_node_traffic_bytes_per_second: cross_node_traffic,
            estimated_transfer_cost_per_second: transfer_cost,
            estimated_transfer_seconds_per_second: transfer_seconds,
        };
        let candidate = CandidateLayout {
            placements,
            replicas_by_node,
            metrics,
            lexical_key,
        };
        self.best_layouts.push(candidate);
        self.best_layouts.sort_by(compare_layouts);
        if self.best_layouts.len() > self.keep_count {
            self.best_layouts.pop();
        }
        true
    }
}

fn domain_key(device: &Device, level: DomainLevel) -> String {
    match level {
        DomainLevel::Node => device.node_id.clone(),
        DomainLevel::Rack => device.rack_id.clone(),
        DomainLevel::Zone => device.zone_id.clone(),
    }
}

fn to_layout(candidate: CandidateLayout, rank: usize) -> Layout {
    Layout {
        rank,
        placements: candidate.placements,
        replicas_by_node: candidate.replicas_by_node,
        metrics: candidate.metrics,
    }
}

fn compare_layouts(left: &CandidateLayout, right: &CandidateLayout) -> Ordering {
    right
        .metrics
        .distinct_zone_domains
        .cmp(&left.metrics.distinct_zone_domains)
        .then_with(|| {
            right
                .metrics
                .distinct_rack_domains
                .cmp(&left.metrics.distinct_rack_domains)
        })
        .then_with(|| {
            right
                .metrics
                .distinct_node_domains
                .cmp(&left.metrics.distinct_node_domains)
        })
        .then_with(|| {
            right
                .metrics
                .balance_score
                .total_cmp(&left.metrics.balance_score)
        })
        .then_with(|| {
            left.metrics
                .estimated_transfer_cost_per_second
                .total_cmp(&right.metrics.estimated_transfer_cost_per_second)
        })
        .then_with(|| {
            left.metrics
                .estimated_transfer_seconds_per_second
                .total_cmp(&right.metrics.estimated_transfer_seconds_per_second)
        })
        .then_with(|| {
            left.metrics
                .cross_node_traffic_bytes_per_second
                .cmp(&right.metrics.cross_node_traffic_bytes_per_second)
        })
        .then_with(|| left.lexical_key.cmp(&right.lexical_key))
}

fn all_routes(input: &Input) -> BTreeMap<(String, String), Route> {
    let mut adjacency = BTreeMap::<String, Vec<(String, Route)>>::new();
    for node in &input.nodes {
        adjacency.entry(node.id.clone()).or_default();
    }
    for link in &input.network_links {
        let route = Route {
            cost_per_gib: link.cost_per_gib,
            bandwidth_bytes_per_sec: link.bandwidth_bytes_per_sec,
        };
        adjacency
            .entry(link.from_node.clone())
            .or_default()
            .push((link.to_node.clone(), route));
        adjacency
            .entry(link.to_node.clone())
            .or_default()
            .push((link.from_node.clone(), route));
    }
    for edges in adjacency.values_mut() {
        edges.sort_by(|left, right| left.0.cmp(&right.0));
    }

    let mut all = BTreeMap::new();
    for source in adjacency.keys() {
        let mut best = BTreeMap::<String, Route>::new();
        let mut visited = BTreeSet::new();
        best.insert(
            source.clone(),
            Route {
                cost_per_gib: 0.0,
                bandwidth_bytes_per_sec: u64::MAX,
            },
        );
        loop {
            let next = best
                .iter()
                .filter(|(node, _)| !visited.contains(*node))
                .min_by(|(left_id, left), (right_id, right)| {
                    left.cost_per_gib
                        .total_cmp(&right.cost_per_gib)
                        .then_with(|| {
                            right
                                .bandwidth_bytes_per_sec
                                .cmp(&left.bandwidth_bytes_per_sec)
                        })
                        .then_with(|| left_id.cmp(right_id))
                })
                .map(|(node, route)| (node.clone(), *route));
            let Some((node, route_so_far)) = next else {
                break;
            };
            visited.insert(node.clone());
            for (neighbor, edge) in &adjacency[&node] {
                if visited.contains(neighbor) {
                    continue;
                }
                let candidate = Route {
                    cost_per_gib: route_so_far.cost_per_gib + edge.cost_per_gib,
                    bandwidth_bytes_per_sec: route_so_far
                        .bandwidth_bytes_per_sec
                        .min(edge.bandwidth_bytes_per_sec),
                };
                let improve = best.get(neighbor).is_none_or(|previous| {
                    candidate
                        .cost_per_gib
                        .total_cmp(&previous.cost_per_gib)
                        .then_with(|| {
                            previous
                                .bandwidth_bytes_per_sec
                                .cmp(&candidate.bandwidth_bytes_per_sec)
                        })
                        == Ordering::Less
                });
                if improve {
                    best.insert(neighbor.clone(), candidate);
                }
            }
        }
        for (target, route) in best {
            if source.as_str() < target.as_str() {
                all.insert((source.clone(), target.clone()), route);
            } else if target.as_str() < source.as_str() {
                all.insert((target, source.clone()), route);
            }
        }
    }
    all
}

fn ordered_pair<'a>(left: &'a str, right: &'a str) -> (&'a str, &'a str) {
    if left < right {
        (left, right)
    } else {
        (right, left)
    }
}

fn require_id(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{field} must not be empty"))
    } else {
        Ok(())
    }
}

fn ranking_description() -> String {
    "maximize zone, rack, then node diversity; maximize node balance_score; minimize transfer cost, transfer time, then cross-node traffic; break ties by node and accelerator id".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_with_three_nodes() -> Input {
        Input {
            model: Model {
                id: "test-model".into(),
                replicas: 2,
                weights_bytes: 80,
                kv_cache_bytes_per_replica: 10,
                runtime_overhead_bytes_per_replica: 10,
                sync_bytes_per_second_per_replica_pair: 1_073_741_824,
            },
            failure_domains: vec![
                FailureDomain {
                    id: "zone-a".into(),
                    level: DomainLevel::Zone,
                    parent_id: None,
                },
                FailureDomain {
                    id: "zone-b".into(),
                    level: DomainLevel::Zone,
                    parent_id: None,
                },
                FailureDomain {
                    id: "rack-a".into(),
                    level: DomainLevel::Rack,
                    parent_id: Some("zone-a".into()),
                },
                FailureDomain {
                    id: "rack-b".into(),
                    level: DomainLevel::Rack,
                    parent_id: Some("zone-a".into()),
                },
                FailureDomain {
                    id: "rack-c".into(),
                    level: DomainLevel::Rack,
                    parent_id: Some("zone-b".into()),
                },
            ],
            nodes: vec![
                Node {
                    id: "n1".into(),
                    failure_domain_id: "rack-a".into(),
                },
                Node {
                    id: "n2".into(),
                    failure_domain_id: "rack-b".into(),
                },
                Node {
                    id: "n3".into(),
                    failure_domain_id: "rack-c".into(),
                },
            ],
            accelerators: vec![
                Accelerator {
                    id: "a1".into(),
                    accelerator_type: "gpu-a".into(),
                    node_id: "n1".into(),
                    memory_bytes: 120,
                    reserved_bytes: 20,
                },
                Accelerator {
                    id: "a2".into(),
                    accelerator_type: "gpu-b".into(),
                    node_id: "n2".into(),
                    memory_bytes: 130,
                    reserved_bytes: 20,
                },
                Accelerator {
                    id: "a3".into(),
                    accelerator_type: "gpu-c".into(),
                    node_id: "n3".into(),
                    memory_bytes: 120,
                    reserved_bytes: 10,
                },
            ],
            network_links: vec![
                NetworkLink {
                    from_node: "n1".into(),
                    to_node: "n2".into(),
                    bandwidth_bytes_per_sec: 100,
                    cost_per_gib: 10.0,
                },
                NetworkLink {
                    from_node: "n2".into(),
                    to_node: "n3".into(),
                    bandwidth_bytes_per_sec: 100,
                    cost_per_gib: 1.0,
                },
                NetworkLink {
                    from_node: "n1".into(),
                    to_node: "n3".into(),
                    bandwidth_bytes_per_sec: 100,
                    cost_per_gib: 20.0,
                },
            ],
            constraints: Constraints {
                separation: Some(SeparationConstraint {
                    level: DomainLevel::Node,
                    max_replicas_per_domain: 1,
                }),
                max_search_states: 1_000,
                alternatives: 5,
            },
        }
    }

    #[test]
    fn ranks_resilient_and_low_transfer_layouts_deterministically() {
        let input = input_with_three_nodes();
        let first = plan(&input).expect("valid input");
        let second = plan(&input).expect("same valid input");
        assert_eq!(first, second);
        let selected = first.selected.expect("a feasible layout");
        assert_eq!(selected.placements[0].accelerator_id, "a2");
        assert_eq!(selected.placements[1].accelerator_id, "a3");
        assert_eq!(selected.metrics.distinct_zone_domains, 2);
        assert_eq!(
            selected.metrics.cross_node_traffic_bytes_per_second,
            1_073_741_824
        );
        assert!(selected.metrics.estimated_transfer_cost_per_second < 10.0);
    }

    #[test]
    fn reports_reserve_aware_memory_infeasibility() {
        let mut input = input_with_three_nodes();
        input.model.replicas = 3;
        input.model.weights_bytes = 100;
        input.model.kv_cache_bytes_per_replica = 20;
        let result = plan(&input).expect("valid but infeasible input");
        assert!(!result.feasible);
        assert!(result.selected.is_none());
        assert_eq!(result.replica_memory_required_bytes, 130);
        assert_eq!(
            result.rejected_constraints[0].code,
            "insufficient_accelerator_memory"
        );
        assert!(result.rejected_constraints[0].examples[0].contains("after 20 reserved"));
        assert_eq!(
            result.rejected_constraints[1].code,
            "insufficient_eligible_accelerators"
        );
    }

    #[test]
    fn failure_domain_limit_explains_an_infeasible_layout() {
        let mut input = input_with_three_nodes();
        input.model.replicas = 3;
        input.constraints.separation = Some(SeparationConstraint {
            level: DomainLevel::Zone,
            max_replicas_per_domain: 1,
        });
        input.nodes[2].failure_domain_id = "rack-a".into();
        input
            .failure_domains
            .retain(|domain| domain.id != "rack-c" && domain.id != "zone-b");
        input
            .network_links
            .retain(|link| link.from_node != "n3" && link.to_node != "n3");
        let result = plan(&input).expect("valid but domain constrained input");
        assert!(!result.feasible);
        let rejection = result
            .rejected_constraints
            .iter()
            .find(|rejection| rejection.code == "failure_domain_separation")
            .expect("domain rejection");
        assert!(rejection.count > 0);
        assert!(rejection.examples[0].contains("zone-a"));
    }

    #[test]
    fn search_limit_is_reported_and_keeps_the_best_layout_found() {
        let mut input = input_with_three_nodes();
        input.model.replicas = 2;
        input.constraints.max_search_states = 3;
        let result = plan(&input).expect("valid bounded search");
        assert!(result.feasible);
        assert_eq!(result.search.states_explored, 3);
        assert!(result.search.truncated);
        assert!(result
            .rejected_constraints
            .iter()
            .any(|rejection| rejection.code == "search_limit_reached"));
    }

    #[test]
    fn validates_domain_references_and_reserved_capacity() {
        let mut input = input_with_three_nodes();
        input.accelerators[0].reserved_bytes = 121;
        assert!(input
            .validate()
            .unwrap_err()
            .contains("reserved_bytes exceeds"));
        input.accelerators[0].reserved_bytes = 20;
        input.nodes[0].failure_domain_id = "missing".into();
        assert!(input
            .validate()
            .unwrap_err()
            .contains("unknown failure domain"));
    }
}
