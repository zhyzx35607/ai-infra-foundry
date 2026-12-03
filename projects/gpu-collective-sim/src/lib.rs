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
    /// Total critical-path time attributed to this contention group.
    pub bottleneck_time_us: f64,
    /// Bytes sent by the attributed bottleneck group in its critical rounds.
    pub bottleneck_bytes: u64,
    /// Number of rounds for which the attributed group set the round duration.
    pub bottleneck_rounds: usize,
    pub transfers: Vec<Transfer>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum SimError {
    Invalid(String),
    Unsupported(String),
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid input: {message}"),
            Self::Unsupported(message) => write!(f, "unsupported case: {message}"),
        }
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

type ScheduledTransfer = (usize, usize, u64);

fn partition_bytes(total: u64, ranks: usize) -> Vec<u64> {
    let count = ranks as u64;
    (0..ranks)
        .map(|rank| total / count + u64::from((rank as u64) < total % count))
        .collect()
}

fn ring_schedule(
    ids: &[usize],
    collective: Collective,
    message_bytes: u64,
) -> Vec<Vec<ScheduledTransfer>> {
    let n = ids.len();
    let chunks = partition_bytes(message_bytes, n);
    let rounds = match collective {
        Collective::AllReduce => 2 * (n - 1),
        Collective::AllGather | Collective::ReduceScatter => n - 1,
    };
    (0..rounds)
        .map(|step| {
            (0..n)
                .map(|rank| {
                    let chunk = (rank + n - (step % n)) % n;
                    (ids[rank], ids[(rank + 1) % n], chunks[chunk])
                })
                .collect()
        })
        .collect()
}

fn tree_schedule(
    ids: &[usize],
    collective: Collective,
    message_bytes: u64,
) -> Vec<Vec<ScheduledTransfer>> {
    let n = ids.len();
    let chunks = partition_bytes(message_bytes, n);
    let mut depth = vec![0usize; n];
    let mut max_depth = 0;
    let mut subtree_bytes = chunks;
    for node in 1..n {
        let parent = (node - 1) / 2;
        depth[node] = depth[parent] + 1;
        max_depth = max_depth.max(depth[node]);
    }
    for node in (1..n).rev() {
        let parent = (node - 1) / 2;
        subtree_bytes[parent] += subtree_bytes[node];
    }

    let mut rounds = Vec::new();
    // Reduction and gather move from the deepest leaves toward the root.
    for level in (1..=max_depth).rev() {
        let mut round = Vec::new();
        for node in 1..n {
            if depth[node] == level {
                let parent = (node - 1) / 2;
                let bytes = match collective {
                    Collective::AllGather => subtree_bytes[node],
                    Collective::AllReduce | Collective::ReduceScatter => message_bytes,
                };
                round.push((ids[node], ids[parent], bytes));
            }
        }
        rounds.push(round);
    }

    if collective != Collective::ReduceScatter {
        // Broadcast the complete result (or gathered payload) from the root.
        for level in 1..=max_depth {
            let mut round = Vec::new();
            for node in 1..n {
                if depth[node] == level {
                    let parent = (node - 1) / 2;
                    round.push((ids[parent], ids[node], message_bytes));
                }
            }
            rounds.push(round);
        }
    } else {
        // The root distributes each rank's reduced shard down the tree.
        for level in 1..=max_depth {
            let mut round = Vec::new();
            for node in 1..n {
                if depth[node] == level {
                    let parent = (node - 1) / 2;
                    round.push((ids[parent], ids[node], subtree_bytes[node]));
                }
            }
            rounds.push(round);
        }
    }
    rounds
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
    let ids: Vec<_> = topology.ranks.iter().map(|r| r.id).collect();
    let schedules = match algorithm {
        Algorithm::Ring => ring_schedule(&ids, collective, message_bytes),
        Algorithm::Tree => tree_schedule(&ids, collective, message_bytes),
    };
    let mut transfers = Vec::new();
    let mut completion = 0.0;
    let mut bottleneck = String::new();
    let mut bottleneck_time_us = 0.0;
    let mut bottleneck_bytes = 0;
    let mut bottleneck_rounds = 0;
    let mut group_critical_time: BTreeMap<String, f64> = BTreeMap::new();
    let mut group_critical_bytes: BTreeMap<String, u64> = BTreeMap::new();
    let mut group_critical_rounds: BTreeMap<String, usize> = BTreeMap::new();
    for (round, events) in schedules.iter().enumerate() {
        let round_start = completion;
        let mut group_end: BTreeMap<String, f64> = BTreeMap::new();
        let mut group_bytes: BTreeMap<String, u64> = BTreeMap::new();
        for &(from, to, bytes) in events {
            let link = topology.link(from, to).ok_or_else(|| {
                SimError::Unsupported(format!("missing directed link {from}->{to}"))
            })?;
            let group = if link.contention_group.is_empty() {
                format!("link:{from}->{to}")
            } else {
                link.contention_group.clone()
            };
            let start = group_end.get(&group).copied().unwrap_or(round_start);
            let end = start + link.latency_us + bytes as f64 / link.bandwidth_bytes_per_us;
            if !end.is_finite() {
                return Err(SimError::Invalid(
                    "transfer cost exceeds representable simulation time".into(),
                ));
            }
            group_end.insert(group.clone(), end);
            let sent = group_bytes.entry(group.clone()).or_default();
            *sent = sent.checked_add(bytes).ok_or_else(|| {
                SimError::Invalid("per-round contention-group byte total overflows u64".into())
            })?;
            transfers.push(Transfer {
                round,
                from,
                to,
                bytes,
                start_us: start,
                end_us: end,
            });
        }
        let round_end = group_end.values().copied().fold(round_start, f64::max);
        let mut round_bottleneck: Option<(&String, f64)> = None;
        for (group, end) in &group_end {
            let duration = *end - round_start;
            if round_bottleneck
                .as_ref()
                .is_none_or(|(_, longest): &(&String, f64)| duration > *longest)
            {
                round_bottleneck = Some((group, duration));
            }
        }
        if let Some((group, duration)) = round_bottleneck {
            let critical_time = group_critical_time.entry(group.clone()).or_default();
            *critical_time += duration;
            if !critical_time.is_finite() {
                return Err(SimError::Invalid(
                    "bottleneck critical-path time exceeds representable simulation time".into(),
                ));
            }
            let critical_bytes = group_critical_bytes.entry(group.clone()).or_default();
            *critical_bytes = critical_bytes
                .checked_add(group_bytes.get(group).copied().unwrap_or_default())
                .ok_or_else(|| SimError::Invalid("bottleneck byte total overflows u64".into()))?;
            *group_critical_rounds.entry(group.clone()).or_default() += 1;
        }
        completion = round_end;
    }
    if let Some((group, time)) =
        group_critical_time
            .iter()
            .max_by(|(left_group, left_time), (right_group, right_time)| {
                left_time
                    .total_cmp(right_time)
                    .then_with(|| right_group.cmp(left_group))
            })
    {
        bottleneck = group.clone();
        bottleneck_time_us = *time;
        bottleneck_bytes = group_critical_bytes[group];
        bottleneck_rounds = group_critical_rounds[group];
    }
    Ok(Estimate {
        collective,
        algorithm,
        message_bytes,
        completion_us: completion,
        bottleneck,
        bottleneck_time_us,
        bottleneck_bytes,
        bottleneck_rounds,
        transfers,
    })
}

pub fn synthetic_topology(ranks: usize, seed: u64) -> Topology {
    let mut x = seed;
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
                x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut random = x;
                random = (random ^ (random >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                random = (random ^ (random >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                random ^= random >> 31;
                let bw = 8_000.0 + (random % 8_000) as f64;
                links.push(Link {
                    from: i,
                    to: j,
                    latency_us: 1.0 + (random % 10) as f64 / 10.0,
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
        serde_json::from_str(include_str!("../fixtures/ring-four.json")).unwrap()
    }
    #[test]
    fn ring_schedule_conserves_bytes_and_scales() {
        let t = ring();
        let a = simulate(&t, Collective::AllReduce, Algorithm::Ring, 400).unwrap();
        let b = simulate(&t, Collective::AllReduce, Algorithm::Ring, 800).unwrap();
        assert_eq!(a.transfers.len(), 24);
        assert_eq!(a.transfers.iter().map(|x| x.bytes).sum::<u64>(), 2400);
        assert_eq!(a.completion_us, 18.0);
        assert_eq!(b.completion_us, 24.0);
        assert_eq!(a.transfers.len(), b.transfers.len());
        assert!(b.transfers.iter().all(|x| x.bytes == 200));
        assert!(b.completion_us > a.completion_us);
        assert_eq!(
            a,
            simulate(&t, Collective::AllReduce, Algorithm::Ring, 400).unwrap()
        );
    }
    #[test]
    fn bandwidth_reduces_transfer_time() {
        let mut t = ring();
        let slow = simulate(&t, Collective::AllGather, Algorithm::Ring, 400).unwrap();
        assert_eq!(slow.completion_us, 9.0);
        for l in &mut t.links {
            l.bandwidth_bytes_per_us *= 2.0;
        }
        let fast = simulate(&t, Collective::AllGather, Algorithm::Ring, 400).unwrap();
        assert_eq!(fast.completion_us, 7.5);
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
        assert_eq!(a.completion_us, 21.0);
    }
    #[test]
    fn ring_gather_and_scatter_have_exact_round_costs_and_uneven_chunks() {
        let t = ring();
        let gather = simulate(&t, Collective::AllGather, Algorithm::Ring, 10).unwrap();
        let scatter = simulate(&t, Collective::ReduceScatter, Algorithm::Ring, 10).unwrap();
        assert_eq!(gather.transfers.len(), 12);
        assert_eq!(gather.transfers.iter().map(|x| x.bytes).sum::<u64>(), 30);
        assert_eq!(scatter.transfers.iter().map(|x| x.bytes).sum::<u64>(), 30);
        assert_eq!(gather.completion_us, 6.09);
        assert_eq!(scatter.completion_us, 6.09);
        assert_eq!(
            gather.transfers.iter().map(|x| x.bytes).collect::<Vec<_>>(),
            scatter
                .transfers
                .iter()
                .map(|x| x.bytes)
                .collect::<Vec<_>>()
        );
    }
    #[test]
    fn tree_gather_and_scatter_account_for_subtree_payloads() {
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
        let gather = simulate(&t, Collective::AllGather, Algorithm::Tree, 400).unwrap();
        let scatter = simulate(&t, Collective::ReduceScatter, Algorithm::Tree, 400).unwrap();
        assert_eq!(gather.transfers.len(), 6);
        assert_eq!(scatter.transfers.len(), 6);
        assert_eq!(gather.transfers.iter().map(|x| x.bytes).sum::<u64>(), 1600);
        assert_eq!(scatter.transfers.iter().map(|x| x.bytes).sum::<u64>(), 1600);
        assert!(gather.transfers.iter().any(|x| x.bytes == 200));
        assert!(scatter.transfers.iter().any(|x| x.bytes == 100));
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
    fn rejects_unrepresentable_bottleneck_byte_totals() {
        let t = Topology {
            ranks: vec![
                Rank {
                    id: 0,
                    placement: "gpu-0".into(),
                },
                Rank {
                    id: 1,
                    placement: "gpu-1".into(),
                },
            ],
            links: vec![
                Link {
                    from: 0,
                    to: 1,
                    latency_us: 0.0,
                    bandwidth_bytes_per_us: 1.0,
                    contention_group: "fabric".into(),
                },
                Link {
                    from: 1,
                    to: 0,
                    latency_us: 0.0,
                    bandwidth_bytes_per_us: 1.0,
                    contention_group: "fabric".into(),
                },
            ],
        };
        assert!(matches!(
            simulate(&t, Collective::AllReduce, Algorithm::Tree, u64::MAX),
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
        assert_eq!(a.transfers[4].start_us, 12.0);
        assert_eq!(a.completion_us, 36.0);
        assert_eq!(a.bottleneck, "shared");
        assert_eq!(a.bottleneck_rounds, 3);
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
        assert!(matches!(
            simulate(&t, Collective::AllReduce, Algorithm::Tree, 1),
            Err(SimError::Unsupported(_))
        ));
    }
}
