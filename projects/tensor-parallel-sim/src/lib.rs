use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    /// Sustained one-way bandwidth in bytes per second.
    pub bandwidth_bytes_per_sec: f64,
    /// One-way message startup latency in seconds.
    pub latency_seconds: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Topology {
    pub ranks: usize,
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collective {
    AllReduce,
    AllGather,
    ReduceScatter,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Ring,
    Tree,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub collective: Collective,
    pub algorithm: Algorithm,
    /// Total tensor size in bytes before sharding.
    pub tensor_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub topology: Topology,
    pub workload: Workload,
}

#[derive(Debug, Clone, Serialize)]
pub struct RankTraffic {
    pub rank: usize,
    pub sent_bytes: u128,
    pub received_bytes: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bottleneck {
    pub from: usize,
    pub to: usize,
    pub bytes: u128,
    pub estimated_seconds: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub collective: Collective,
    pub algorithm: Algorithm,
    pub ranks: usize,
    pub tensor_bytes: u64,
    pub rounds: usize,
    pub critical_path_seconds: f64,
    pub traffic: Vec<RankTraffic>,
    pub bottleneck: Option<Bottleneck>,
    pub assumptions: Vec<String>,
}

fn ceil_div(n: u128, d: u128) -> u128 {
    n / d + u128::from(!n.is_multiple_of(d))
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        let n = self.topology.ranks;
        if n < 2 {
            return Err("topology must contain at least two ranks".into());
        }
        if self.workload.tensor_bytes == 0 {
            return Err("tensor_bytes must be positive".into());
        }
        if self.topology.links.is_empty() {
            return Err("topology must define links".into());
        }
        for link in &self.topology.links {
            if link.from >= n || link.to >= n || link.from == link.to {
                return Err("link endpoints must be distinct valid ranks".into());
            }
            if !link.bandwidth_bytes_per_sec.is_finite() || link.bandwidth_bytes_per_sec <= 0.0 {
                return Err("link bandwidth must be finite and positive".into());
            }
            if !link.latency_seconds.is_finite() || link.latency_seconds < 0.0 {
                return Err("link latency must be finite and nonnegative".into());
            }
        }
        Ok(())
    }

    pub fn simulate(&self) -> Result<Report, String> {
        self.validate()?;
        let n = self.topology.ranks;
        let size = self.workload.tensor_bytes as u128;
        let (rounds, edge_schedule): (usize, Vec<(usize, usize, u128, usize)>) =
            match (self.workload.collective, self.workload.algorithm) {
                (Collective::AllReduce, Algorithm::Ring) => {
                    let rounds = 2 * (n - 1);
                    let chunk = ceil_div(size, n as u128);
                    let schedule = (0..rounds)
                        .flat_map(|stage| {
                            (0..n).map(move |rank| (rank, (rank + 1) % n, chunk, stage))
                        })
                        .collect();
                    (rounds, schedule)
                }
                (Collective::AllGather, Algorithm::Ring)
                | (Collective::ReduceScatter, Algorithm::Ring) => {
                    let rounds = n - 1;
                    let chunk = ceil_div(size, n as u128);
                    let schedule = (0..rounds)
                        .flat_map(|stage| {
                            (0..n).map(move |rank| (rank, (rank + 1) % n, chunk, stage))
                        })
                        .collect();
                    (rounds, schedule)
                }
                (collective, Algorithm::Tree) => {
                    let rounds = (usize::BITS - (n - 1).leading_zeros()) as usize;
                    let is_gather_or_scatter = !matches!(collective, Collective::AllReduce);
                    let chunk = if is_gather_or_scatter {
                        ceil_div(size, n as u128)
                    } else {
                        size
                    };
                    let mut schedule = Vec::new();
                    for level in 0..rounds {
                        let stride = 1usize << level;
                        let width = stride.min(n - stride);
                        for base in (0..n).step_by(stride * 2) {
                            for offset in 0..width {
                                let a = base + offset;
                                let b = a + stride;
                                if b < n {
                                    schedule.push((a, b, chunk, level));
                                }
                            }
                        }
                    }
                    if matches!(collective, Collective::AllReduce) {
                        let forward = schedule.clone();
                        schedule.extend(
                            forward
                                .into_iter()
                                .map(|(a, b, x, stage)| (b, a, x, stage + rounds)),
                        );
                    }
                    (
                        if matches!(collective, Collective::AllReduce) {
                            rounds * 2
                        } else {
                            rounds
                        },
                        schedule,
                    )
                }
            };
        let mut sent = vec![0u128; n];
        let mut received = vec![0u128; n];
        let mut edge_bytes: BTreeMap<(usize, usize), u128> = BTreeMap::new();
        let mut stage_edges: BTreeMap<usize, Vec<(usize, usize, u128)>> = BTreeMap::new();
        for (from, to, bytes, stage) in edge_schedule {
            sent[from] = sent[from].checked_add(bytes).ok_or("traffic overflow")?;
            received[to] = received[to].checked_add(bytes).ok_or("traffic overflow")?;
            *edge_bytes.entry((from, to)).or_default() += bytes;
            stage_edges
                .entry(stage)
                .or_default()
                .push((from, to, bytes));
        }
        let mut critical_path_seconds = 0.0;
        let mut bottleneck: Option<Bottleneck> = None;
        for edges in stage_edges.values() {
            let mut stage_max = 0.0f64;
            for &(from, to, bytes) in edges {
                let link = self
                    .topology
                    .links
                    .iter()
                    .filter(|l| l.from == from && l.to == to)
                    .min_by(|a, b| {
                        a.bandwidth_bytes_per_sec
                            .total_cmp(&b.bandwidth_bytes_per_sec)
                    })
                    .ok_or_else(|| format!("missing directed link {from}->{to}"))?;
                let elapsed = link.latency_seconds + bytes as f64 / link.bandwidth_bytes_per_sec;
                if elapsed > stage_max {
                    stage_max = elapsed;
                    bottleneck = Some(Bottleneck {
                        from,
                        to,
                        bytes,
                        estimated_seconds: elapsed,
                    });
                }
            }
            critical_path_seconds += stage_max;
        }
        let traffic = (0..n)
            .map(|rank| RankTraffic {
                rank,
                sent_bytes: sent[rank],
                received_bytes: received[rank],
            })
            .collect();
        Ok(Report {
            schema_version: 1,
            collective: self.workload.collective,
            algorithm: self.workload.algorithm,
            ranks: n,
            tensor_bytes: self.workload.tensor_bytes,
            rounds,
            critical_path_seconds,
            traffic,
            bottleneck,
            assumptions: vec!["Each listed link is a directed, independent full-duplex path.".into(), "Each communication round uses one message startup per participating directed edge; transfer time is bytes divided by link bandwidth.".into(), "Ring schedules use rank order and equal chunks rounded up to whole bytes.".into(), "Tree schedules use a rank-0 binary reduction/broadcast or gather/scatter tree and charge each tree edge the stated chunk size.".into(), "Contention, protocol overhead, compute time, and overlap are excluded.".into()],
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepFixture {
    pub topologies: BTreeMap<String, Topology>,
    pub tensor_bytes: Vec<u64>,
    pub collectives: Vec<Collective>,
    pub algorithms: Vec<Algorithm>,
}

pub fn sweep(fixture: &SweepFixture) -> Result<Vec<Report>, String> {
    if fixture.tensor_bytes.is_empty()
        || fixture.collectives.is_empty()
        || fixture.algorithms.is_empty()
        || fixture.topologies.is_empty()
    {
        return Err("sweep dimensions cannot be empty".into());
    }
    let mut reports = Vec::new();
    for topology in fixture.topologies.values() {
        for &tensor_bytes in &fixture.tensor_bytes {
            for &collective in &fixture.collectives {
                for &algorithm in &fixture.algorithms {
                    reports.push(
                        Scenario {
                            topology: topology.clone(),
                            workload: Workload {
                                collective,
                                algorithm,
                                tensor_bytes,
                            },
                        }
                        .simulate()?,
                    );
                }
            }
        }
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_rank(collective: Collective, algorithm: Algorithm) -> Scenario {
        Scenario {
            topology: Topology {
                ranks: 2,
                links: vec![
                    Link {
                        from: 0,
                        to: 1,
                        bandwidth_bytes_per_sec: 1_000_000_000.0,
                        latency_seconds: 0.000001,
                    },
                    Link {
                        from: 1,
                        to: 0,
                        bandwidth_bytes_per_sec: 1_000_000_000.0,
                        latency_seconds: 0.000001,
                    },
                ],
            },
            workload: Workload {
                collective,
                algorithm,
                tensor_bytes: 100,
            },
        }
    }

    #[test]
    fn two_rank_ring_cost_matches_hand_calculation() {
        let report = two_rank(Collective::AllReduce, Algorithm::Ring)
            .simulate()
            .unwrap();
        assert_eq!(report.rounds, 2);
        assert_eq!(report.traffic[0].sent_bytes, 100);
        assert_eq!(report.traffic[0].received_bytes, 100);
        assert!((report.critical_path_seconds - 0.0000021).abs() < 1e-12);
    }

    #[test]
    fn fixture_sweep_is_byte_stable_and_tree_cost_is_analytic() {
        let fixture: SweepFixture =
            serde_json::from_str(include_str!("../examples/sweep.json")).unwrap();
        let first = sweep(&fixture).unwrap();
        let second = sweep(&fixture).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        let tree = two_rank(Collective::AllReduce, Algorithm::Tree)
            .simulate()
            .unwrap();
        assert_eq!(tree.rounds, 2);
        assert_eq!(tree.traffic[0].sent_bytes, 100);
        assert!((tree.critical_path_seconds - 0.0000022).abs() < 1e-12);
    }
}
