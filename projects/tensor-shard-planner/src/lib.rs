use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, BinaryHeap};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tensor { pub name: String, pub dimensions: Vec<u64>, pub element_bytes: u64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device { pub id: String, pub memory_bytes: u64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub bandwidth_bytes_per_sec: f64,
    #[serde(default)] pub latency_sec: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology { pub links: Vec<Link> }
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind { RowParallel, ColumnParallel }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ParallelLayout { pub kind: LayoutKind, pub dimension: usize }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario { pub tensor: Tensor, pub devices: Vec<Device>, pub topology: Topology, pub layouts: Vec<ParallelLayout> }
#[derive(Clone, Debug, Serialize)]
pub struct Shard { pub device: String, pub dimensions: Vec<u64>, pub elements: u64, pub memory_bytes: u64 }
#[derive(Clone, Debug, Serialize)]
pub struct Communication { pub collective: String, pub bytes_per_device: u64, pub total_bytes_sent: u64, pub estimated_time_sec: f64 }
#[derive(Clone, Debug, Serialize)]
pub struct Plan { pub layout: ParallelLayout, pub feasible: bool, pub reason: Option<String>, pub shards: Vec<Shard>, pub communication: Option<Communication>, pub total_memory_bytes: u64 }
#[derive(Clone, Debug, Serialize)]
pub struct PlanOutput { pub schema_version: u32, pub plans: Vec<Plan> }

#[derive(Debug)]
pub enum PlannerError { Invalid(String), Overflow }
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Invalid(message) => write!(f, "invalid scenario: {message}"), Self::Overflow => write!(f, "tensor size overflow") }
    }
}
impl std::error::Error for PlannerError {}

impl Scenario {
    pub fn plan(&self) -> Result<PlanOutput, PlannerError> {
        self.validate()?;
        let mut plans = self.layouts.iter().map(|layout| self.plan_layout(layout)).collect::<Result<Vec<_>, _>>()?;
        plans.sort_by(|a, b| b.feasible.cmp(&a.feasible)
            .then_with(|| a.communication.as_ref().map_or(f64::INFINITY, |c| c.estimated_time_sec).total_cmp(&b.communication.as_ref().map_or(f64::INFINITY, |c| c.estimated_time_sec)))
            .then_with(|| a.layout.kind.cmp(&b.layout.kind)).then_with(|| a.layout.dimension.cmp(&b.layout.dimension)));
        Ok(PlanOutput { schema_version: 1, plans })
    }

    fn validate(&self) -> Result<(), PlannerError> {
        if self.tensor.name.trim().is_empty() || self.tensor.dimensions.is_empty() || self.tensor.dimensions.contains(&0) || self.tensor.element_bytes == 0 {
            return Err(PlannerError::Invalid("tensor name, dimensions, and element size must be nonzero".into()));
        }
        self.tensor.elements()?;
        if self.devices.is_empty() { return Err(PlannerError::Invalid("at least one device is required".into())); }
        let mut ids = BTreeSet::new();
        for device in &self.devices {
            if device.id.trim().is_empty() || device.memory_bytes == 0 || !ids.insert(device.id.as_str()) {
                return Err(PlannerError::Invalid("device IDs must be unique and memory capacity positive".into()));
            }
        }
        if self.layouts.is_empty() { return Err(PlannerError::Invalid("at least one layout is required".into())); }
        for layout in &self.layouts {
            if layout.dimension >= self.tensor.dimensions.len() { return Err(PlannerError::Invalid(format!("layout dimension {} is out of range", layout.dimension))); }
            if self.tensor.dimensions[layout.dimension] < self.devices.len() as u64 {
                return Err(PlannerError::Invalid(format!("dimension {} is smaller than the device count", layout.dimension)));
            }
        }
        for link in &self.topology.links {
            if link.from == link.to || !ids.contains(link.from.as_str()) || !ids.contains(link.to.as_str()) || !link.bandwidth_bytes_per_sec.is_finite() || link.bandwidth_bytes_per_sec <= 0.0 || !link.latency_sec.is_finite() || link.latency_sec < 0.0 {
                return Err(PlannerError::Invalid("topology links must join declared devices with positive bandwidth and nonnegative latency".into()));
            }
        }
        Ok(())
    }

    fn plan_layout(&self, layout: &ParallelLayout) -> Result<Plan, PlannerError> {
        let shards = self.shards(layout)?;
        let total_memory_bytes = shards.iter().try_fold(0u64, |sum, shard| sum.checked_add(shard.memory_bytes).ok_or(PlannerError::Overflow))?;
        let overloaded: Vec<_> = shards.iter().filter(|shard| shard.memory_bytes > self.devices.iter().find(|d| d.id == shard.device).map_or(0, |d| d.memory_bytes)).collect();
        let reason = if overloaded.is_empty() { None } else { Some(format!("device memory capacity exceeded: {}", overloaded.iter().map(|s| format!("{} requires {} bytes", s.device, s.memory_bytes)).collect::<Vec<_>>().join(", "))) };
        let (communication, reason) = if let Some(reason) = reason {
            (None, Some(reason))
        } else {
            match self.communication(layout, &shards) {
                Ok(communication) => (Some(communication), None),
                Err(error) => (None, Some(error.to_string())),
            }
        };
        Ok(Plan { layout: layout.clone(), feasible: reason.is_none(), reason, shards, communication, total_memory_bytes })
    }

    fn shards(&self, layout: &ParallelLayout) -> Result<Vec<Shard>, PlannerError> {
        let count = self.devices.len() as u64;
        let dimension = self.tensor.dimensions[layout.dimension];
        let base = dimension / count;
        let remainder = dimension % count;
        self.devices.iter().enumerate().map(|(index, device)| {
            let mut dimensions = self.tensor.dimensions.clone();
            dimensions[layout.dimension] = base + u64::from((index as u64) < remainder);
            let elements = dimensions.iter().try_fold(1u64, |n, &d| n.checked_mul(d).ok_or(PlannerError::Overflow))?;
            let memory_bytes = elements.checked_mul(self.tensor.element_bytes).ok_or(PlannerError::Overflow)?;
            Ok(Shard { device: device.id.clone(), dimensions, elements, memory_bytes })
        }).collect()
    }

    fn communication(&self, layout: &ParallelLayout, shards: &[Shard]) -> Result<Communication, PlannerError> {
        let n = self.devices.len() as u64;
        if n == 1 { return Ok(Communication { collective: collective_name(layout.kind).into(), bytes_per_device: 0, total_bytes_sent: 0, estimated_time_sec: 0.0 }); }
        // Ring all-reduce sends and receives 2*(N-1)/N shard bytes per rank.
        // All-gather sends (N-1)/N output bytes per rank. Integer totals use
        // the aggregate equivalent, retaining exact byte counts.
        let shard_total = shards.iter().try_fold(0u64, |sum, shard| sum.checked_add(shard.memory_bytes).ok_or(PlannerError::Overflow))?;
        let rounds = n - 1;
        let multiplier = if layout.kind == LayoutKind::RowParallel { 2 } else { 1 };
        let total_bytes_sent = shard_total.checked_mul(rounds).and_then(|v| v.checked_mul(multiplier)).ok_or(PlannerError::Overflow)? / n;
        let bytes_per_device = total_bytes_sent.checked_div(n).unwrap_or(0);
        let mut estimated_time_sec: f64 = 0.0;
        // Model each ordered peer transfer with the lowest-cost route under
        // latency + serialization cost, then take the slowest rank's sum.
        for (source_index, source) in self.devices.iter().enumerate() {
            let mut rank_cost = 0.0;
            for (destination_index, destination) in self.devices.iter().enumerate() {
                if source_index == destination_index { continue; }
                let volume = shards[source_index].memory_bytes as f64 / n as f64;
                rank_cost += self.route_cost(&source.id, &destination.id, volume)?;
            }
            estimated_time_sec = estimated_time_sec.max(rank_cost);
        }
        Ok(Communication { collective: collective_name(layout.kind).into(), bytes_per_device, total_bytes_sent, estimated_time_sec })
    }

    fn route_cost(&self, from: &str, to: &str, bytes: f64) -> Result<f64, PlannerError> {
        // Dijkstra over additive link latency and transfer time.
        let mut distances = vec![f64::INFINITY; self.devices.len()];
        let source = self.devices.iter().position(|d| d.id == from).ok_or_else(|| PlannerError::Invalid(format!("unknown device {from}")))?;
        let target = self.devices.iter().position(|d| d.id == to).ok_or_else(|| PlannerError::Invalid(format!("unknown device {to}")))?;
        distances[source] = 0.0;
        let mut queue = BinaryHeap::new();
        queue.push(QueueEntry { cost: 0.0, node: source });
        while let Some(QueueEntry { cost, node }) = queue.pop() {
            if cost > distances[node] { continue; }
            if node == target { return Ok(cost); }
            for link in self.topology.links.iter().filter(|link| link.from == self.devices[node].id) {
                let next = self.devices.iter().position(|d| d.id == link.to).ok_or_else(|| PlannerError::Invalid("topology references unknown device".into()))?;
                let candidate = cost + link.latency_sec + bytes / link.bandwidth_bytes_per_sec;
                if candidate < distances[next] {
                    distances[next] = candidate;
                    queue.push(QueueEntry { cost: candidate, node: next });
                }
            }
        }
        Err(PlannerError::Invalid(format!("no topology route from {from} to {to}")))
    }
}

#[derive(Clone, Copy)]
struct QueueEntry { cost: f64, node: usize }
impl PartialEq for QueueEntry { fn eq(&self, other: &Self) -> bool { self.cost.to_bits() == other.cost.to_bits() && self.node == other.node } }
impl Eq for QueueEntry {}
impl PartialOrd for QueueEntry { fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) } }
impl Ord for QueueEntry { fn cmp(&self, other: &Self) -> std::cmp::Ordering { other.cost.total_cmp(&self.cost).then_with(|| other.node.cmp(&self.node)) } }
fn collective_name(kind: LayoutKind) -> &'static str { match kind { LayoutKind::RowParallel => "all_reduce", LayoutKind::ColumnParallel => "all_gather" } }

impl Tensor {
    fn elements(&self) -> Result<u64, PlannerError> { self.dimensions.iter().try_fold(1u64, |n, &d| n.checked_mul(d).ok_or(PlannerError::Overflow)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(memory: u64) -> Scenario {
        Scenario { tensor: Tensor { name: "weight".into(), dimensions: vec![8, 4], element_bytes: 2 },
            devices: vec![Device { id: "a".into(), memory_bytes: memory }, Device { id: "b".into(), memory_bytes: memory }],
            topology: Topology { links: vec![Link { from: "a".into(), to: "b".into(), bandwidth_bytes_per_sec: 1000.0, latency_sec: 0.001 }, Link { from: "b".into(), to: "a".into(), bandwidth_bytes_per_sec: 1000.0, latency_sec: 0.001 }] },
            layouts: vec![ParallelLayout { kind: LayoutKind::RowParallel, dimension: 0 }, ParallelLayout { kind: LayoutKind::ColumnParallel, dimension: 1 }] }
    }
    #[test]
    fn shards_conserve_tensor_elements_and_memory_failures_are_explained() {
        let feasible = scenario(64).plan().unwrap();
        assert!(feasible.plans.iter().all(|p| p.feasible));
        assert!(feasible.plans.iter().all(|p| p.shards.iter().map(|s| s.elements).sum::<u64>() == 32));
        let infeasible = scenario(31).plan().unwrap();
        assert!(infeasible.plans.iter().all(|p| !p.feasible && p.reason.is_some()));
    }
    #[test]
    fn missing_routes_make_the_assignment_infeasible() {
        let mut input = scenario(64);
        input.topology.links.pop();
        let output = input.plan().unwrap();
        assert!(output.plans.iter().all(|p| !p.feasible && p.reason.as_deref().unwrap().contains("no topology route")));
    }
}
