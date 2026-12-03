//! Deterministic weighted rendezvous placement with optional hard capacities.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const TWO_POW_53: f64 = 9_007_199_254_740_992.0;

/// A placement candidate. Weight is a positive relative share; capacity is a
/// maximum key count in capacity-aware mode. Unhealthy nodes never receive keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub weight: f64,
    pub capacity: usize,
    pub healthy: bool,
}

impl Node {
    pub fn new(id: impl Into<String>, weight: f64, capacity: usize, healthy: bool) -> Self {
        Self {
            id: id.into(),
            weight,
            capacity,
            healthy,
        }
    }
}

/// A complete key assignment and its per-node accounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub assignments: BTreeMap<String, String>,
    pub loads: BTreeMap<String, usize>,
    /// Number of keys beyond each node's declared capacity. Zero entries are omitted.
    pub overloaded: BTreeMap<String, usize>,
}

/// Difference between two placements. Movement ratio uses keys present in both
/// placements as its denominator; additions and removals are reported separately.
#[derive(Clone, Debug, PartialEq)]
pub struct MovementReport {
    pub moved_keys: Vec<String>,
    pub moved: usize,
    pub unchanged: usize,
    pub added: usize,
    pub removed: usize,
    pub movement_ratio: f64,
    pub loads_before: BTreeMap<String, usize>,
    pub loads_after: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacementError {
    EmptyKey,
    DuplicateKey(String),
    EmptyNodeId,
    DuplicateNodeId(String),
    InvalidWeight(String),
    ZeroCapacity(String),
    NoHealthyNodes,
    OverloadLimitExceeded { node_id: String, limit: usize },
}

impl fmt::Display for PlacementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyKey => write!(f, "keys must not be empty"),
            Self::DuplicateKey(key) => write!(f, "duplicate key: {key}"),
            Self::EmptyNodeId => write!(f, "node IDs must not be empty"),
            Self::DuplicateNodeId(id) => write!(f, "duplicate node ID: {id}"),
            Self::InvalidWeight(id) => {
                write!(f, "node {id} must have a finite, positive weight")
            }
            Self::ZeroCapacity(id) => write!(f, "node {id} must have positive capacity"),
            Self::NoHealthyNodes => write!(f, "at least one healthy node is required"),
            Self::OverloadLimitExceeded { node_id, limit } => write!(
                f,
                "capacity and overload limit cannot place all keys (node {node_id}, limit {limit})"
            ),
        }
    }
}

impl Error for PlacementError {}

/// Return the weighted rendezvous race cost for a key and node. Lower values
/// win. The exponential-race formulation `-ln(U) / weight` gives a node
/// selection probability proportional to its positive weight.
pub fn weighted_rendezvous_score(
    key: &str,
    node_id: &str,
    weight: f64,
    seed: u64,
) -> Result<f64, PlacementError> {
    if node_id.is_empty() {
        return Err(PlacementError::EmptyNodeId);
    }
    if !weight.is_finite() || weight <= 0.0 {
        return Err(PlacementError::InvalidWeight(node_id.to_owned()));
    }
    let hash = rendezvous_hash(key, node_id, seed);
    // The midpoint mapping keeps U strictly inside (0, 1), avoiding ln(0).
    let uniform = (((hash >> 11) as f64) + 0.5) / TWO_POW_53;
    Ok((-uniform.ln()).ln() - weight.ln())
}

/// Assign every key to its highest-ranked healthy rendezvous candidate.
pub fn place_unbounded(
    keys: &[String],
    nodes: &[Node],
    seed: u64,
) -> Result<Placement, PlacementError> {
    let (ordered_keys, healthy_nodes) = validate_input(keys, nodes)?;
    let mut assignments = BTreeMap::new();
    let mut loads = initial_loads(nodes);

    for key in ordered_keys {
        let winner = ranked_nodes(key, &healthy_nodes, seed)
            .into_iter()
            .next()
            .expect("input validation guarantees a healthy node");
        assignments.insert(key.clone(), winner.id.clone());
        *loads
            .get_mut(&winner.id)
            .expect("all nodes have a load counter") += 1;
    }

    let overloaded = overages(nodes, &loads);
    Ok(Placement {
        assignments,
        loads,
        overloaded,
    })
}

/// Assign keys in sorted key order, preferring each key's rendezvous ranking
/// among nodes with spare capacity. If all nodes are full, the least-overloaded
/// node is selected (rendezvous score breaks equal-overload ties), subject to a
/// per-node overload ceiling. This makes overload explicit and bounded.
pub fn place_capacity_aware(
    keys: &[String],
    nodes: &[Node],
    seed: u64,
    overload_limit_per_node: usize,
) -> Result<Placement, PlacementError> {
    let (ordered_keys, healthy_nodes) = validate_input(keys, nodes)?;
    let mut assignments = BTreeMap::new();
    let mut loads = initial_loads(nodes);

    for key in ordered_keys {
        let ranking = ranked_nodes(key, &healthy_nodes, seed);
        let available = ranking
            .iter()
            .find(|node| loads.get(&node.id).copied().unwrap_or_default() < node.capacity)
            .copied();
        let selected = if let Some(node) = available {
            node
        } else {
            let mut overflow_candidates: Vec<&Node> = ranking
                .iter()
                .copied()
                .filter(|node| {
                    loads.get(&node.id).copied().unwrap_or_default()
                        < node.capacity.saturating_add(overload_limit_per_node)
                })
                .collect();
            overflow_candidates.sort_by(|left, right| {
                let left_over = loads[&left.id] - left.capacity + 1;
                let right_over = loads[&right.id] - right.capacity + 1;
                let left_fraction = left_over as f64 / left.capacity as f64;
                let right_fraction = right_over as f64 / right.capacity as f64;
                left_fraction
                    .total_cmp(&right_fraction)
                    .then_with(|| {
                        score_for(key, left, seed).total_cmp(&score_for(key, right, seed))
                    })
                    .then_with(|| left.id.cmp(&right.id))
            });
            overflow_candidates.first().copied().ok_or_else(|| {
                let node_id = healthy_nodes
                    .iter()
                    .min_by(|left, right| {
                        loads[&left.id]
                            .cmp(&loads[&right.id])
                            .then_with(|| left.id.cmp(&right.id))
                    })
                    .map(|node| node.id.clone())
                    .unwrap_or_default();
                PlacementError::OverloadLimitExceeded {
                    node_id,
                    limit: overload_limit_per_node,
                }
            })?
        };
        assignments.insert(key.clone(), selected.id.clone());
        *loads
            .get_mut(&selected.id)
            .expect("all nodes have a load counter") += 1;
    }

    let overloaded = overages(nodes, &loads);

    Ok(Placement {
        assignments,
        loads,
        overloaded,
    })
}

/// Compare assignments over the union of both key sets.
pub fn compare(before: &Placement, after: &Placement) -> MovementReport {
    let before_keys: BTreeSet<&String> = before.assignments.keys().collect();
    let after_keys: BTreeSet<&String> = after.assignments.keys().collect();
    let mut moved_keys = Vec::new();
    let mut unchanged = 0;
    let mut added = 0;
    let mut removed = 0;

    for key in before_keys.union(&after_keys) {
        match (before.assignments.get(*key), after.assignments.get(*key)) {
            (Some(before_node), Some(after_node)) if before_node == after_node => unchanged += 1,
            (Some(_), Some(_)) => moved_keys.push((*key).clone()),
            (None, Some(_)) => added += 1,
            (Some(_), None) => removed += 1,
            (None, None) => unreachable!("key came from the union"),
        }
    }
    let shared = moved_keys.len() + unchanged;

    MovementReport {
        moved: moved_keys.len(),
        unchanged,
        added,
        removed,
        movement_ratio: if shared == 0 {
            0.0
        } else {
            moved_keys.len() as f64 / shared as f64
        },
        moved_keys,
        loads_before: before.loads.clone(),
        loads_after: after.loads.clone(),
    }
}

fn validate_input<'a>(
    keys: &'a [String],
    nodes: &'a [Node],
) -> Result<(Vec<&'a String>, Vec<&'a Node>), PlacementError> {
    let mut seen_keys = BTreeSet::new();
    let mut ordered_keys = Vec::with_capacity(keys.len());
    for key in keys {
        if key.is_empty() {
            return Err(PlacementError::EmptyKey);
        }
        if !seen_keys.insert(key.as_str()) {
            return Err(PlacementError::DuplicateKey(key.clone()));
        }
        ordered_keys.push(key);
    }
    ordered_keys.sort_unstable();

    let mut seen_nodes = BTreeSet::new();
    let mut healthy_nodes = Vec::new();
    for node in nodes {
        if node.id.is_empty() {
            return Err(PlacementError::EmptyNodeId);
        }
        if !seen_nodes.insert(node.id.as_str()) {
            return Err(PlacementError::DuplicateNodeId(node.id.clone()));
        }
        if !node.weight.is_finite() || node.weight <= 0.0 {
            return Err(PlacementError::InvalidWeight(node.id.clone()));
        }
        if node.capacity == 0 {
            return Err(PlacementError::ZeroCapacity(node.id.clone()));
        }
        if node.healthy {
            healthy_nodes.push(node);
        }
    }
    if healthy_nodes.is_empty() {
        return Err(PlacementError::NoHealthyNodes);
    }
    Ok((ordered_keys, healthy_nodes))
}

fn initial_loads(nodes: &[Node]) -> BTreeMap<String, usize> {
    nodes.iter().map(|node| (node.id.clone(), 0)).collect()
}

fn overages(nodes: &[Node], loads: &BTreeMap<String, usize>) -> BTreeMap<String, usize> {
    nodes
        .iter()
        .filter_map(|node| {
            let excess = loads[&node.id].saturating_sub(node.capacity);
            (excess > 0).then(|| (node.id.clone(), excess))
        })
        .collect()
}

fn ranked_nodes<'a>(key: &str, nodes: &[&'a Node], seed: u64) -> Vec<&'a Node> {
    let mut ranking = nodes.to_vec();
    ranking.sort_by(|left, right| {
        score_for(key, left, seed)
            .total_cmp(&score_for(key, right, seed))
            .then_with(|| left.id.cmp(&right.id))
    });
    ranking
}

fn score_for(key: &str, node: &Node, seed: u64) -> f64 {
    let hash = rendezvous_hash(key, &node.id, seed);
    let uniform = (((hash >> 11) as f64) + 0.5) / TWO_POW_53;
    (-uniform.ln()).ln() - node.weight.ln()
}

fn rendezvous_hash(key: &str, node_id: &str, seed: u64) -> u64 {
    let mut hash = FNV_OFFSET ^ mix64(seed);
    for byte in b"rendezvous-shard-planner-v1" {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME);
    }
    for (tag, value) in [(0x4b_u8, key.as_bytes()), (0x4e_u8, node_id.as_bytes())] {
        hash = (hash ^ u64::from(tag)).wrapping_mul(FNV_PRIME);
        for byte in (value.len() as u64).to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        for byte in value {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME);
        }
    }
    mix64(hash)
}

fn mix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}
