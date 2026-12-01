use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub devices: Vec<String>,
    #[serde(default)]
    pub placements: BTreeMap<String, String>,
    pub links: Vec<Link>,
    pub tensor_bytes: u64,
    #[serde(default = "default_algorithms")]
    pub algorithms: Vec<Algorithm>,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub benchmark_sizes: Vec<u64>,
}
fn default_algorithms() -> Vec<Algorithm> {
    vec![Algorithm::Ring, Algorithm::Tree]
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub bandwidth_bytes_per_sec: f64,
    pub latency_sec: f64,
    #[serde(default)]
    pub contention_group: Option<String>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Ring,
    Tree,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Collective {
    AllReduce,
    AllGather,
    ReduceScatter,
}
#[derive(Clone, Debug, Serialize)]
pub struct Transfer {
    pub step: usize,
    pub phase: String,
    pub from: String,
    pub to: String,
    pub bytes: u64,
    pub start_sec: f64,
    pub finish_sec: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct LinkMetric {
    pub from: String,
    pub to: String,
    pub bytes: u64,
    pub busy_sec: f64,
    pub utilization: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct ResultSet {
    pub algorithm: Algorithm,
    pub collective: Collective,
    pub completion_time_sec: f64,
    pub total_bytes_sent: u64,
    pub bottleneck: Option<String>,
    pub critical_path: Vec<Transfer>,
    pub links: Vec<LinkMetric>,
    pub schedule: Vec<Transfer>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Output {
    pub schema_version: u32,
    pub seed: u64,
    pub results: Vec<ResultSet>,
    pub comparison: Comparison,
}
#[derive(Clone, Debug, Serialize)]
pub struct Comparison {
    pub faster: Option<Algorithm>,
    pub ring_over_tree_speedup: Option<f64>,
}
#[derive(Debug)]
pub enum SimError {
    Invalid(String),
    NoRoute(String, String),
    Overflow,
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid scenario: {s}"),
            Self::NoRoute(a, b) => write!(f, "no route from {a} to {b}"),
            Self::Overflow => write!(f, "transfer volume overflow"),
        }
    }
}
impl std::error::Error for SimError {}

impl Scenario {
    pub fn simulate(&self) -> Result<Output, SimError> {
        self.validate()?;
        let mut results = Vec::new();
        for &a in &self.algorithms {
            for c in [
                Collective::AllReduce,
                Collective::AllGather,
                Collective::ReduceScatter,
            ] {
                results.push(self.run(a, c, self.tensor_bytes)?);
            }
        }
        let ring = results
            .iter()
            .find(|r| r.algorithm == Algorithm::Ring && r.collective == Collective::AllReduce);
        let tree = results
            .iter()
            .find(|r| r.algorithm == Algorithm::Tree && r.collective == Collective::AllReduce);
        let (faster, speedup) = match (ring, tree) {
            (Some(r), Some(t)) if r.completion_time_sec < t.completion_time_sec => (
                Some(Algorithm::Ring),
                Some(t.completion_time_sec / r.completion_time_sec),
            ),
            (Some(r), Some(t)) if t.completion_time_sec < r.completion_time_sec => (
                Some(Algorithm::Tree),
                Some(t.completion_time_sec / r.completion_time_sec),
            ),
            (Some(_), Some(_)) => (None, Some(1.0)),
            _ => (None, None),
        };
        Ok(Output {
            schema_version: 2,
            seed: self.seed,
            results,
            comparison: Comparison {
                faster,
                ring_over_tree_speedup: speedup,
            },
        })
    }
    fn validate(&self) -> Result<(), SimError> {
        if self.devices.len() < 2 {
            return Err(SimError::Invalid(
                "at least two devices are required".into(),
            ));
        }
        let names: BTreeSet<_> = self.devices.iter().collect();
        if names.len() != self.devices.len() || self.devices.iter().any(String::is_empty) {
            return Err(SimError::Invalid(
                "device names must be nonempty and unique".into(),
            ));
        }
        if self.algorithms.is_empty() {
            return Err(SimError::Invalid(
                "at least one algorithm is required".into(),
            ));
        }
        let mut edges = BTreeSet::new();
        for l in &self.links {
            if !names.contains(&l.from) || !names.contains(&l.to) || l.from == l.to {
                return Err(SimError::Invalid(
                    "links must connect distinct declared devices".into(),
                ));
            }
            if !l.bandwidth_bytes_per_sec.is_finite()
                || l.bandwidth_bytes_per_sec <= 0.
                || !l.latency_sec.is_finite()
                || l.latency_sec < 0.
            {
                return Err(SimError::Invalid(
                    "bandwidth must be positive and latency nonnegative".into(),
                ));
            }
            if !edges.insert((&l.from, &l.to)) {
                return Err(SimError::Invalid("duplicate directed link".into()));
            }
        }
        for d in self.placements.keys() {
            if !names.contains(d) {
                return Err(SimError::Invalid(
                    "placement references unknown device".into(),
                ));
            }
        }
        Ok(())
    }
    fn route(&self, from: &str, to: &str) -> Result<Vec<usize>, SimError> {
        let mut q = vec![from.to_owned()];
        let mut prev = BTreeMap::<String, (String, usize)>::new();
        let mut seen = BTreeSet::from([from.to_owned()]);
        let mut h = 0;
        while h < q.len() {
            let a = q[h].clone();
            h += 1;
            if a == to {
                break;
            }
            let mut adj: Vec<_> = self
                .links
                .iter()
                .enumerate()
                .filter(|(_, l)| l.from == a)
                .collect();
            adj.sort_by(|a, b| a.1.to.cmp(&b.1.to));
            for (i, l) in adj {
                if seen.insert(l.to.clone()) {
                    prev.insert(l.to.clone(), (a.clone(), i));
                    q.push(l.to.clone())
                }
            }
        }
        if !seen.contains(to) {
            return Err(SimError::NoRoute(from.into(), to.into()));
        }
        let mut p = Vec::new();
        let mut a = to.to_owned();
        while a != from {
            let (x, i) = prev[&a].clone();
            p.push(i);
            a = x
        }
        p.reverse();
        Ok(p)
    }
    fn run(
        &self,
        algorithm: Algorithm,
        collective: Collective,
        bytes: u64,
    ) -> Result<ResultSet, SimError> {
        let n = self.devices.len();
        let mut ops = Vec::<(usize, String, String, String, u64)>::new();
        let chunk = bytes / n as u64;
        let rem = bytes % n as u64;
        let sizes: Vec<_> = (0..n)
            .map(|i| chunk + u64::from((i as u64) < rem))
            .collect();
        let mut push_ring = |phase: &str, rounds: usize, offset: usize, payloads: &[u64]| {
            for step in 0..rounds {
                for rank in 0..n {
                    let ci = (rank + n - step + offset) % n;
                    ops.push((
                        step,
                        phase.into(),
                        self.devices[rank].clone(),
                        self.devices[(rank + 1) % n].clone(),
                        payloads[ci],
                    ));
                }
            }
        };
        match (algorithm, collective) {
            (Algorithm::Ring, Collective::AllReduce) => {
                push_ring("reduce_scatter", n - 1, 0, &sizes);
                for step in 0..n - 1 {
                    for rank in 0..n {
                        let ci = (rank + n - step + 1) % n;
                        ops.push((
                            n - 1 + step,
                            "all_gather".into(),
                            self.devices[rank].clone(),
                            self.devices[(rank + 1) % n].clone(),
                            sizes[ci],
                        ));
                    }
                }
            }
            (Algorithm::Ring, Collective::ReduceScatter) => {
                push_ring("reduce_scatter", n - 1, 0, &sizes)
            }
            (Algorithm::Ring, Collective::AllGather) => push_ring("all_gather", n - 1, 0, &sizes),
            (Algorithm::Tree, Collective::AllReduce) => {
                let mut stride = 1;
                let mut step = 0;
                while stride < n {
                    for r in 0..n {
                        if r % (stride * 2) == 0 && r + stride < n {
                            ops.push((
                                step,
                                "reduce".into(),
                                self.devices[r + stride].clone(),
                                self.devices[r].clone(),
                                bytes,
                            ));
                        }
                    }
                    stride *= 2;
                    step += 1
                }
                let mut levels = Vec::new();
                let mut w = 1;
                while w < n {
                    levels.push(w);
                    w *= 2
                }
                for (s, &stride) in levels.iter().rev().enumerate() {
                    for r in 0..n {
                        if r % (stride * 2) == 0 && r + stride < n {
                            ops.push((
                                s,
                                "broadcast".into(),
                                self.devices[r].clone(),
                                self.devices[r + stride].clone(),
                                bytes,
                            ));
                        }
                    }
                }
            }
            (Algorithm::Tree, c) => {
                let phase = if c == Collective::AllGather {
                    "all_gather"
                } else {
                    "reduce_scatter"
                };
                let mut stride = 1;
                let mut step = 0;
                while stride < n {
                    for r in 0..n {
                        if r % (stride * 2) == 0 && r + stride < n {
                            ops.push((
                                step,
                                phase.into(),
                                if c == Collective::AllGather {
                                    self.devices[r].clone()
                                } else {
                                    self.devices[r + stride].clone()
                                },
                                if c == Collective::AllGather {
                                    self.devices[r + stride].clone()
                                } else {
                                    self.devices[r].clone()
                                },
                                bytes,
                            ));
                        }
                    }
                    stride *= 2;
                    step += 1
                }
            }
        }
        let mut link_ready = vec![0.; self.links.len()];
        let mut groups = BTreeMap::<String, f64>::new();
        let mut link_bytes = vec![0u64; self.links.len()];
        let mut sched = Vec::new();
        let mut maxstep = BTreeMap::<usize, f64>::new();
        for (step, phase, from, to, b) in ops {
            let mut t = maxstep.get(&step.saturating_sub(1)).copied().unwrap_or(0.);
            for i in self.route(&from, &to)? {
                let l = &self.links[i];
                let key = l
                    .contention_group
                    .clone()
                    .unwrap_or_else(|| format!("link:{i}"));
                let start = t.max(link_ready[i]).max(*groups.get(&key).unwrap_or(&0.));
                let finish = start + l.latency_sec + b as f64 / l.bandwidth_bytes_per_sec;
                link_ready[i] = finish;
                groups.insert(key, finish);
                link_bytes[i] = link_bytes[i].checked_add(b).ok_or(SimError::Overflow)?;
                sched.push(Transfer {
                    step,
                    phase: phase.clone(),
                    from: l.from.clone(),
                    to: l.to.clone(),
                    bytes: b,
                    start_sec: start,
                    finish_sec: finish,
                });
                t = finish;
            }
            maxstep
                .entry(step)
                .and_modify(|x| *x = x.max(t))
                .or_insert(t);
        }
        let completion = sched.iter().map(|x| x.finish_sec).fold(0., f64::max);
        let links = self
            .links
            .iter()
            .enumerate()
            .map(|(i, l)| LinkMetric {
                from: l.from.clone(),
                to: l.to.clone(),
                bytes: link_bytes[i],
                busy_sec: link_ready[i],
                utilization: if completion == 0. {
                    0.
                } else {
                    link_ready[i] / completion
                },
            })
            .collect();
        let total = link_bytes
            .iter()
            .try_fold(0u64, |a, b| a.checked_add(*b).ok_or(SimError::Overflow))?;
        let bottleneck = self
            .links
            .iter()
            .enumerate()
            .max_by(|(a, _), (b, _)| link_ready[*a].total_cmp(&link_ready[*b]))
            .map(|(_, l)| format!("{} -> {}", l.from, l.to));
        Ok(ResultSet {
            algorithm,
            collective,
            completion_time_sec: completion,
            total_bytes_sent: total,
            bottleneck,
            critical_path: sched.last().cloned().into_iter().collect(),
            links,
            schedule: sched,
        })
    }
    pub fn benchmark(&self) -> Result<Vec<Output>, SimError> {
        let sizes = if self.benchmark_sizes.is_empty() {
            vec![self.tensor_bytes]
        } else {
            self.benchmark_sizes.clone()
        };
        let mut out = Vec::new();
        for size in sizes {
            let mut s = self.clone();
            s.tensor_bytes = size;
            out.push(s.simulate()?)
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Scenario {
        serde_json::from_str(include_str!("../scenarios/fixed-topology.json")).unwrap()
    }
    #[test]
    fn deterministic_conserving_and_scaling() {
        let s = fixture();
        let a = s.simulate().unwrap();
        let b = s.simulate().unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        let r = a
            .results
            .iter()
            .find(|x| x.algorithm == Algorithm::Ring && x.collective == Collective::AllReduce)
            .unwrap();
        assert_eq!(
            r.total_bytes_sent,
            2 * (s.devices.len() as u64 - 1) * s.tensor_bytes
        );
        let mut big = s.clone();
        big.tensor_bytes *= 2;
        assert!(
            big.simulate().unwrap().results[0].completion_time_sec
                > a.results[0].completion_time_sec
        );
        let mut fast = s;
        for l in &mut fast.links {
            l.bandwidth_bytes_per_sec *= 2.
        }
        assert!(
            fast.simulate().unwrap().results[0].completion_time_sec
                < a.results[0].completion_time_sec
        )
    }
    #[test]
    fn rejects_unreachable_topology() {
        let s = Scenario {
            devices: vec!["a".into(), "b".into()],
            placements: BTreeMap::new(),
            links: vec![],
            tensor_bytes: 8,
            algorithms: vec![Algorithm::Ring],
            seed: 0,
            benchmark_sizes: vec![],
        };
        assert!(matches!(s.simulate(), Err(SimError::NoRoute(_, _))))
    }
}
