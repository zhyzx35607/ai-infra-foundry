use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Topology {
    pub ranks: Vec<Rank>,
    pub links: Vec<Link>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rank {
    pub id: usize,
    pub placement: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    pub latency_us: f64,
    pub bandwidth_bytes_per_us: f64,
    #[serde(default)]
    pub contention_group: String,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Collective {
    AllReduce,
    AllGather,
    ReduceScatter,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Ring,
    Tree,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Transfer {
    pub round: usize,
    pub from: usize,
    pub to: usize,
    pub bytes: u64,
    pub start_us: f64,
    pub end_us: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Estimate {
    pub collective: Collective,
    pub algorithm: Algorithm,
    pub message_bytes: u64,
    pub completion_us: f64,
    pub bottleneck: String,
    pub transfers: Vec<Transfer>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum SimError {
    Invalid(String),
    Unsupported(String),
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SimError {}

impl Topology {
    pub fn validate(&self) -> Result<(), SimError> {
        let ids: BTreeSet<_> = self.ranks.iter().map(|r| r.id).collect();
        if self.ranks.len() < 2 || ids.len() != self.ranks.len() {
            return Err(SimError::Invalid(
                "topology requires at least two uniquely identified ranks".into(),
            ));
        }
        if self.ranks.iter().any(|r| r.placement.is_empty()) {
            return Err(SimError::Invalid("rank placement must be nonempty".into()));
        }
        let mut edges = BTreeSet::new();
        for l in &self.links {
            if !ids.contains(&l.from)
                || !ids.contains(&l.to)
                || l.from == l.to
                || !l.latency_us.is_finite()
                || l.latency_us < 0.0
                || !l.bandwidth_bytes_per_us.is_finite()
                || l.bandwidth_bytes_per_us <= 0.0
            {
                return Err(SimError::Invalid(
                    "invalid link endpoint, latency, or bandwidth".into(),
                ));
            }
            if !edges.insert((l.from, l.to)) {
                return Err(SimError::Invalid("duplicate directed link".into()));
            }
        }
        Ok(())
    }
    fn link(&self, a: usize, b: usize) -> Option<&Link> {
        self.links.iter().find(|l| l.from == a && l.to == b)
    }
}

pub fn simulate(
    topology: &Topology,
    collective: Collective,
    algorithm: Algorithm,
    message_bytes: u64,
) -> Result<Estimate, SimError> {
    topology.validate()?;
    if message_bytes == 0 {
        return Err(SimError::Invalid("message size must be positive".into()));
    }
    let n = topology.ranks.len();
    let ids: Vec<_> = topology.ranks.iter().map(|r| r.id).collect();
    let mut schedules: Vec<Vec<(usize, usize, u64)>> = Vec::new();
    match algorithm {
        Algorithm::Ring => {
            if n < 2 {
                return Err(SimError::Unsupported(
                    "ring requires at least two ranks".into(),
                ));
            }
            let chunks: Vec<u64> = (0..n)
                .map(|i| {
                    message_bytes / n as u64 + u64::from((i as u64) < message_bytes % n as u64)
                })
                .collect();
            let rounds = match collective {
                Collective::AllReduce => 2 * (n - 1),
                _ => n - 1,
            };
            for step in 0..rounds {
                let mut round = Vec::new();
                for rank in 0..n {
                    let from = ids[rank];
                    let to = ids[(rank + 1) % n];
                    let chunk = match collective {
                        Collective::AllReduce if step < n - 1 => (rank + n - (step % n)) % n,
                        Collective::AllReduce => (rank + n - ((step - (n - 1) + 1) % n)) % n,
                        Collective::AllGather => (rank + n - (step % n)) % n,
                        Collective::ReduceScatter => (rank + n - (step % n)) % n,
                    };
                    round.push((from, to, chunks[chunk]));
                }
                schedules.push(round);
            }
        }
        Algorithm::Tree => {
            if n < 2 {
                return Err(SimError::Unsupported(
                    "tree requires at least two ranks".into(),
                ));
            }
            let rounds = (usize::BITS - (n - 1).leading_zeros()) as usize;
            match collective {
                Collective::AllReduce => {
                    for phase in 0..2 {
                        for r in 0..rounds {
                            let stride = 1usize << r;
                            let mut round = Vec::new();
                            if phase == 0 {
                                for i in (0..n).step_by(stride * 2) {
                                    if i + stride < n {
                                        round.push((ids[i + stride], ids[i], message_bytes));
                                    }
                                }
                            } else {
                                for i in (0..n).step_by(stride * 2) {
                                    if i + stride < n {
                                        round.push((ids[i], ids[i + stride], message_bytes));
                                    }
                                }
                            }
                            schedules.push(round);
                        }
                    }
                }
                Collective::ReduceScatter => {
                    for r in 0..rounds {
                        let stride = 1usize << r;
                        let mut round = Vec::new();
                        for i in (0..n).step_by(stride * 2) {
                            if i + stride < n {
                                round.push((ids[i + stride], ids[i], message_bytes));
                            }
                        }
                        schedules.push(round);
                    }
                }
                Collective::AllGather => {
                    for r in (0..rounds).rev() {
                        let stride = 1usize << r;
                        let mut round = Vec::new();
                        for i in (0..n).step_by(stride * 2) {
                            if i + stride < n {
                                round.push((ids[i], ids[i + stride], message_bytes));
                            }
                        }
                        schedules.push(round);
                    }
                }
            }
        }
    }
    let mut groups: BTreeMap<String, f64> = BTreeMap::new();
    let mut transfers = Vec::new();
    let mut completion = 0.0;
    let mut bottleneck = String::new();
    for (round, events) in schedules.iter().enumerate() {
        let mut group_end: BTreeMap<String, f64> = BTreeMap::new();
        for &(from, to, bytes) in events {
            let link = topology.link(from, to).ok_or_else(|| {
                SimError::Unsupported(format!("missing directed link {from}->{to}"))
            })?;
            let group = if link.contention_group.is_empty() {
                format!("{from}->{to}")
            } else {
                link.contention_group.clone()
            };
            let start = group_end.get(&group).copied().unwrap_or(0.0);
            let end = start + link.latency_us + bytes as f64 / link.bandwidth_bytes_per_us;
            group_end.insert(group.clone(), end);
            groups.insert(
                group.clone(),
                groups.get(&group).copied().unwrap_or(0.0) + (end - start),
            );
            transfers.push(Transfer {
                round,
                from,
                to,
                bytes,
                start_us: start,
                end_us: end,
            });
            if end > completion {
                completion = end;
                bottleneck = group;
            }
        }
    }
    Ok(Estimate {
        collective,
        algorithm,
        message_bytes,
        completion_us: completion,
        bottleneck,
        transfers,
    })
}

pub fn synthetic_topology(ranks: usize, seed: u64) -> Topology {
    let mut x = seed | 1;
    let mut rs = Vec::new();
    for id in 0..ranks {
        rs.push(Rank {
            id,
            placement: format!("node-{}", id % 2),
        });
    }
    let mut links = Vec::new();
    for i in 0..ranks {
        for j in 0..ranks {
            if i != j {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let bw = 8_000.0 + (x % 8_000) as f64;
                links.push(Link {
                    from: i,
                    to: j,
                    latency_us: 1.0 + (x % 10) as f64 / 10.0,
                    bandwidth_bytes_per_us: bw,
                    contention_group: format!("fabric-{}", i % 2),
                });
            }
        }
    }
    Topology { ranks: rs, links }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ring() -> Topology {
        Topology {
            ranks: (0..4)
                .map(|id| Rank {
                    id,
                    placement: format!("gpu-{id}"),
                })
                .collect(),
            links: (0..4)
                .map(|i| Link {
                    from: i,
                    to: (i + 1) % 4,
                    latency_us: 2.0,
                    bandwidth_bytes_per_us: 100.0,
                    contention_group: format!("l{i}"),
                })
                .collect(),
        }
    }
    #[test]
    fn ring_schedule_conserves_bytes_and_scales() {
        let t = ring();
        let a = simulate(&t, Collective::AllReduce, Algorithm::Ring, 400).unwrap();
        let b = simulate(&t, Collective::AllReduce, Algorithm::Ring, 800).unwrap();
        assert_eq!(a.transfers.len(), 24);
        assert_eq!(a.transfers.iter().map(|x| x.bytes).sum::<u64>(), 2400);
        assert_eq!(a.transfers.len(), b.transfers.len());
        assert!(b.transfers.iter().all(|x| x.bytes == 200));
        assert!(b.completion_us > a.completion_us);
    }
    #[test]
    fn bandwidth_reduces_transfer_time() {
        let mut t = ring();
        let slow = simulate(&t, Collective::AllGather, Algorithm::Ring, 400).unwrap();
        for l in &mut t.links {
            l.bandwidth_bytes_per_us *= 2.0;
        }
        let fast = simulate(&t, Collective::AllGather, Algorithm::Ring, 400).unwrap();
        assert!(fast.completion_us < slow.completion_us);
    }
    #[test]
    fn tree_schedules_use_logarithmic_rounds() {
        let mut t = ring();
        t.links.extend((0..4).flat_map(|i| {
            (0..4)
                .filter(move |&j| j != i && j != (i + 1) % 4)
                .map(move |j| Link {
                    from: i,
                    to: j,
                    latency_us: 1.0,
                    bandwidth_bytes_per_us: 100.0,
                    contention_group: String::new(),
                })
        }));
        let a = simulate(&t, Collective::AllReduce, Algorithm::Tree, 400).unwrap();
        assert_eq!(a.transfers.len(), 6);
        assert!(a.transfers.iter().all(|x| x.bytes == 400));
    }
    #[test]
    fn rejects_invalid_topology_and_zero_message() {
        let mut t = ring();
        t.links[0].bandwidth_bytes_per_us = 0.0;
        assert!(matches!(
            simulate(&t, Collective::AllGather, Algorithm::Ring, 1),
            Err(SimError::Invalid(_))
        ));
        let t = ring();
        assert!(matches!(
            simulate(&t, Collective::AllGather, Algorithm::Ring, 0),
            Err(SimError::Invalid(_))
        ));
    }
    #[test]
    fn shared_contention_serializes_transfers_in_round() {
        let mut t = ring();
        for l in &mut t.links {
            l.contention_group = "shared".into();
        }
        let a = simulate(&t, Collective::AllGather, Algorithm::Ring, 400).unwrap();
        let first_round: Vec<_> = a.transfers.iter().filter(|x| x.round == 0).collect();
        assert_eq!(first_round[0].start_us, 0.0);
        assert_eq!(first_round[3].end_us, 12.0);
    }
    #[test]
    fn rejects_missing_route() {
        let t = Topology {
            ranks: vec![
                Rank {
                    id: 0,
                    placement: "a".into(),
                },
                Rank {
                    id: 1,
                    placement: "b".into(),
                },
            ],
            links: vec![],
        };
        assert!(matches!(
            simulate(&t, Collective::AllGather, Algorithm::Ring, 1),
            Err(SimError::Unsupported(_))
        ));
    }
}
