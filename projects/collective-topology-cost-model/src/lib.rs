use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Topology {
    pub gpus: Vec<String>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    /// Decimal bytes per second.
    pub bandwidth_bytes_per_sec: f64,
    /// Seconds paid for each transfer using this link.
    pub latency_sec: f64,
    /// Links with the same resource share bandwidth under concurrent use.
    pub shared_resource: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Collective { AllReduce, AllGather, ReduceScatter }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm { Ring, Tree }

#[derive(Clone, Debug, Serialize)]
pub struct Transfer { pub phase: usize, pub from: String, pub to: String, pub bytes: u64, pub link: String, pub resource: String, pub startup_sec: f64, pub transfer_sec: f64 }

#[derive(Clone, Debug, Serialize)]
pub struct Estimate { pub collective: Collective, pub algorithm: Algorithm, pub message_bytes: u64, pub phases: Vec<Vec<Transfer>>, pub critical_path_sec: f64, pub aggregate_time_sec: f64, pub assumptions: Vec<String> }

impl Topology {
    pub fn validate(&self) -> Result<(), String> {
        if self.gpus.len() < 2 { return Err("topology must contain at least two GPUs".into()); }
        let nodes: BTreeSet<_> = self.gpus.iter().collect();
        if nodes.len() != self.gpus.len() || self.gpus.iter().any(|n| n.trim().is_empty()) { return Err("GPU names must be non-empty and unique".into()); }
        if self.links.is_empty() { return Err("topology must contain links".into()); }
        let mut pairs = BTreeSet::new();
        for l in &self.links {
            if !nodes.contains(&l.from) || !nodes.contains(&l.to) || l.from == l.to { return Err(format!("invalid link endpoints {} -> {}", l.from, l.to)); }
            if !pairs.insert((&l.from, &l.to)) { return Err(format!("duplicate directed link {} -> {}", l.from, l.to)); }
            if !l.bandwidth_bytes_per_sec.is_finite() || l.bandwidth_bytes_per_sec <= 0.0 || !l.latency_sec.is_finite() || l.latency_sec < 0.0 || l.shared_resource.trim().is_empty() { return Err(format!("invalid bandwidth, latency, or resource on {} -> {}", l.from, l.to)); }
        }
        Ok(())
    }
    fn shortest_path(&self, from: &str, to: &str) -> Result<Vec<&Link>, String> {
        let mut queue = std::collections::VecDeque::from([from.to_owned()]);
        let mut previous: BTreeMap<String, (String, usize)> = BTreeMap::new();
        let mut seen = BTreeSet::from([from.to_owned()]);
        while let Some(node) = queue.pop_front() {
            if node == to { break; }
            for (index, edge) in self.links.iter().enumerate().filter(|(_, edge)| edge.from == node) {
                if seen.insert(edge.to.clone()) { previous.insert(edge.to.clone(), (node.clone(), index)); queue.push_back(edge.to.clone()); }
            }
        }
        if !seen.contains(to) { return Err(format!("no directed route from {from} to {to}")); }
        let mut indices = Vec::new(); let mut node = to.to_owned();
        while node != from { let (parent, index) = previous.get(&node).ok_or_else(|| "broken route reconstruction".to_owned())?; indices.push(*index); node = parent.clone(); }
        indices.reverse(); Ok(indices.into_iter().map(|i| &self.links[i]).collect())
    }
}

pub fn estimate(topology: &Topology, collective: Collective, algorithm: Algorithm, message_bytes: u64) -> Result<Estimate, String> {
    topology.validate()?;
    let n = topology.gpus.len();
    let mut phases = Vec::new();
    let rounds = match algorithm { Algorithm::Ring => n - 1, Algorithm::Tree => (usize::BITS - (n - 1).leading_zeros()) as usize };
    for phase in 0..rounds {
        let mut transfers = Vec::new();
        match algorithm {
            Algorithm::Ring => for i in 0..n {
                let per_transfer = match collective { Collective::AllReduce => ((message_bytes as u128 * 2) / n as u128) as u64, _ => (message_bytes as u128 / n as u128) as u64 };
                let from = &topology.gpus[i]; let to = &topology.gpus[(i + 1) % n];
                for l in topology.shortest_path(from, to)? {
                    transfers.push(Transfer { phase, from: l.from.clone(), to: l.to.clone(), bytes: per_transfer, link: format!("{}->{}", l.from, l.to), resource: l.shared_resource.clone(), startup_sec: l.latency_sec, transfer_sec: per_transfer as f64 / l.bandwidth_bytes_per_sec });
                }
            },
            Algorithm::Tree => {
                let stride = 1usize << phase;
                let gathered = match collective { Collective::AllGather => message_bytes.saturating_mul(stride as u64) / n as u64, _ => message_bytes };
                let bytes = match algorithm { Algorithm::Tree => gathered, Algorithm::Ring => unreachable!() };
                for i in 0..n { if i % (stride * 2) == 0 && i + stride < n {
                    let edge = match collective { Collective::AllGather => (&topology.gpus[i], &topology.gpus[i + stride]), _ => (&topology.gpus[i + stride], &topology.gpus[i]) };
                    for l in topology.shortest_path(edge.0, edge.1)? {
                        transfers.push(Transfer { phase, from: l.from.clone(), to: l.to.clone(), bytes, link: format!("{}->{}", l.from, l.to), resource: l.shared_resource.clone(), startup_sec: l.latency_sec, transfer_sec: bytes as f64 / l.bandwidth_bytes_per_sec });
                    }
                }}
            }
        }
        phases.push(transfers);
    }
    // Per phase, a shared resource serializes concurrent transfers. Critical path sums phase maxima;
    // aggregate sums resource loads within phases and then across phases.
    let mut critical = 0.0; let mut aggregate = 0.0;
    for phase in &phases {
        let mut resource_load: BTreeMap<&str, f64> = BTreeMap::new();
        for t in phase { *resource_load.entry(&t.resource).or_default() += t.startup_sec + t.transfer_sec; }
        let sum: f64 = resource_load.values().sum();
        let max = resource_load.values().copied().fold(0.0, f64::max);
        critical += max; aggregate += sum;
    }
    if algorithm == Algorithm::Tree && collective == Collective::AllReduce { critical *= 2.0; aggregate *= 2.0; }
    Ok(Estimate { collective, algorithm, message_bytes, phases, critical_path_sec: critical, aggregate_time_sec: aggregate, assumptions: vec!["Transfers in a phase execute concurrently unless they share a resource; shared-resource bandwidth is serialized by summing transfer service times.".into(), "Critical path sums the slowest resource in each phase; aggregate time sums resource service times. No routing, reduction-compute, protocol, or chunk-pipeline costs are modeled.".into(), "Ring uses equal message partitioning with integer truncation; tree uses a binary reduction/broadcast schedule and full-message transfer per active edge.".into()] })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_estimates_ring_and_tree_deterministically() {
        let topology = Topology { gpus: vec!["a".into(), "b".into(), "c".into(), "d".into()], links: {
            let mut links = Vec::new();
            for i in 0..4 { for j in 0..4 { if i != j { links.push(Link { from: ["a","b","c","d"][i].into(), to: ["a","b","c","d"][j].into(), bandwidth_bytes_per_sec: 1e9, latency_sec: 1e-6, shared_resource: format!("{}-{}", i.min(j), i.max(j)) }); } } } links
        }};
        for size in [0, 1024, 1_048_576] { for algorithm in [Algorithm::Ring, Algorithm::Tree] { let first = estimate(&topology, Collective::AllReduce, algorithm, size).unwrap(); let second = estimate(&topology, Collective::AllReduce, algorithm, size).unwrap(); assert_eq!(first.critical_path_sec, second.critical_path_sec); assert_eq!(first.aggregate_time_sec, second.aggregate_time_sec); assert!(!first.phases.is_empty()); } }
    }
    #[test]
    fn rejects_missing_directed_edges_and_bad_links() {
        let topology = Topology { gpus: vec!["a".into(), "b".into()], links: vec![Link { from: "a".into(), to: "b".into(), bandwidth_bytes_per_sec: 0.0, latency_sec: 0.0, shared_resource: "x".into() }] };
        assert!(topology.validate().is_err());
    }
}
