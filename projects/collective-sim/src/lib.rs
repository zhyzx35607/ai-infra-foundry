use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub devices: Vec<String>,
    pub links: Vec<Link>,
    pub tensor_bytes: u64,
    #[serde(default = "default_algorithms")]
    pub algorithms: Vec<Algorithm>,
}
fn default_algorithms() -> Vec<Algorithm> {
    vec![Algorithm::Ring, Algorithm::Tree]
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    /// Bytes per second.
    pub bandwidth_bytes_per_sec: f64,
    /// One-way propagation/launch latency in seconds.
    pub latency_sec: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Ring,
    Tree,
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
    pub completion_time_sec: f64,
    pub total_bytes_sent: u64,
    pub critical_path: Vec<Transfer>,
    pub links: Vec<LinkMetric>,
    pub schedule: Vec<Transfer>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Output {
    pub schema_version: u32,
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
        for &algorithm in &self.algorithms {
            results.push(self.simulate_algorithm(algorithm)?);
        }
        let ring = results.iter().find(|r| r.algorithm == Algorithm::Ring);
        let tree = results.iter().find(|r| r.algorithm == Algorithm::Tree);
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
            schema_version: 1,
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
        let mut names = BTreeSet::new();
        for d in &self.devices {
            if d.is_empty() || !names.insert(d) {
                return Err(SimError::Invalid(
                    "device names must be nonempty and unique".into(),
                ));
            }
        }
        if self.algorithms.is_empty() {
            return Err(SimError::Invalid(
                "at least one algorithm is required".into(),
            ));
        }
        for l in &self.links {
            if !names.contains(&l.from) || !names.contains(&l.to) || l.from == l.to {
                return Err(SimError::Invalid(
                    "links must connect distinct declared devices".into(),
                ));
            }
            if !l.bandwidth_bytes_per_sec.is_finite()
                || l.bandwidth_bytes_per_sec <= 0.0
                || !l.latency_sec.is_finite()
                || l.latency_sec < 0.0
            {
                return Err(SimError::Invalid(
                    "link bandwidth must be positive and latency nonnegative".into(),
                ));
            }
        }
        Ok(())
    }

    fn route(&self, from: &str, to: &str) -> Result<Vec<usize>, SimError> {
        let mut queue = vec![from.to_owned()];
        let mut prev: BTreeMap<String, (String, usize)> = BTreeMap::new();
        let mut seen = BTreeSet::from([from.to_owned()]);
        let mut head = 0;
        while head < queue.len() {
            let at = queue[head].clone();
            head += 1;
            if at == to {
                break;
            }
            let mut adjacent: Vec<_> = self
                .links
                .iter()
                .enumerate()
                .filter(|(_, l)| l.from == at)
                .collect();
            adjacent.sort_by(|a, b| a.1.to.cmp(&b.1.to));
            for (idx, l) in adjacent {
                if seen.insert(l.to.clone()) {
                    prev.insert(l.to.clone(), (at.clone(), idx));
                    queue.push(l.to.clone());
                }
            }
        }
        if !seen.contains(to) {
            return Err(SimError::NoRoute(from.into(), to.into()));
        }
        let mut route = Vec::new();
        let mut at = to.to_owned();
        while at != from {
            let (p, i) = prev[&at].clone();
            route.push(i);
            at = p;
        }
        route.reverse();
        Ok(route)
    }

    fn simulate_algorithm(&self, algorithm: Algorithm) -> Result<ResultSet, SimError> {
        let n = self.devices.len();
        let mut ops: Vec<(usize, String, String, String, u64)> = Vec::new();
        match algorithm {
            Algorithm::Ring => {
                let chunk = self.tensor_bytes / n as u64;
                let rem = self.tensor_bytes % n as u64;
                let sizes: Vec<u64> = (0..n)
                    .map(|i| chunk + u64::from((i as u64) < rem))
                    .collect();
                for step in 0..n - 1 {
                    for rank in 0..n {
                        let ci = (rank + n - step) % n;
                        ops.push((
                            step,
                            "reduce_scatter".into(),
                            self.devices[rank].clone(),
                            self.devices[(rank + 1) % n].clone(),
                            sizes[ci],
                        ));
                    }
                }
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
            Algorithm::Tree => {
                let mut stride = 1;
                let mut step = 0;
                while stride < n {
                    for rank in 0..n {
                        if rank % (stride * 2) == 0 && rank + stride < n {
                            ops.push((
                                step,
                                "reduce".into(),
                                self.devices[rank + stride].clone(),
                                self.devices[rank].clone(),
                                self.tensor_bytes,
                            ));
                        }
                    }
                    stride *= 2;
                    step += 1;
                }
                let mut levels = Vec::new();
                let mut width = 1;
                while width < n {
                    levels.push(width);
                    width *= 2;
                }
                for (step, &stride) in levels.iter().rev().enumerate() {
                    for rank in 0..n {
                        if rank % (stride * 2) == 0 && rank + stride < n {
                            ops.push((
                                step,
                                "broadcast".into(),
                                self.devices[rank].clone(),
                                self.devices[rank + stride].clone(),
                                self.tensor_bytes,
                            ));
                        }
                    }
                }
            }
        }
        let mut finish_by_link = vec![0.0f64; self.links.len()];
        let mut byte_by_link = vec![0u64; self.links.len()];
        let mut transfers: Vec<Transfer> = Vec::new();
        let mut end_by_step = BTreeMap::<usize, (f64, usize)>::new();
        let mut predecessor = Vec::<Option<usize>>::new();
        let mut stage_ready = 0.0;
        let mut stage_predecessor = None;
        for (step, phase, from, to, bytes) in ops {
            if step > 0 && !end_by_step.contains_key(&step) {
                if let Some((time, idx)) = end_by_step.get(&(step - 1)).copied() {
                    stage_ready = time;
                    stage_predecessor = Some(idx);
                }
            }
            let route = self.route(&from, &to)?;
            let (mut ready, mut pred) = (stage_ready, stage_predecessor);
            let mut path = Vec::new();
            for idx in route {
                let l = &self.links[idx];
                let link_pred = if finish_by_link[idx] > ready {
                    transfers
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.from == l.from && t.to == l.to)
                        .max_by(|a, b| a.1.finish_sec.total_cmp(&b.1.finish_sec))
                        .map(|(i, _)| i)
                } else {
                    None
                };
                let start = ready.max(finish_by_link[idx]);
                let finish = start + l.latency_sec + bytes as f64 / l.bandwidth_bytes_per_sec;
                finish_by_link[idx] = finish;
                byte_by_link[idx] = byte_by_link[idx]
                    .checked_add(bytes)
                    .ok_or(SimError::Overflow)?;
                ready = finish;
                pred = if link_pred.is_some() { link_pred } else { pred };
                path.push((idx, start, finish, pred));
            }
            for (idx, start, finish, pred_idx) in path {
                let l = &self.links[idx];
                let i = transfers.len();
                transfers.push(Transfer {
                    step,
                    phase: phase.clone(),
                    from: l.from.clone(),
                    to: l.to.clone(),
                    bytes,
                    start_sec: start,
                    finish_sec: finish,
                });
                predecessor.push(pred_idx);
                pred = Some(i);
            }
            end_by_step
                .entry(step)
                .and_modify(|v| {
                    if ready > v.0 {
                        *v = (ready, pred.unwrap_or(v.1));
                    }
                })
                .or_insert((ready, pred.unwrap_or(0)));
        }
        let completion = transfers.iter().map(|t| t.finish_sec).fold(0.0, f64::max);
        let links = self
            .links
            .iter()
            .enumerate()
            .map(|(i, l)| LinkMetric {
                from: l.from.clone(),
                to: l.to.clone(),
                bytes: byte_by_link[i],
                busy_sec: finish_by_link[i],
                utilization: if completion == 0.0 {
                    0.0
                } else {
                    finish_by_link[i] / completion
                },
            })
            .collect();
        let mut critical = Vec::new();
        if let Some((mut idx, _)) = transfers
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.finish_sec.total_cmp(&b.1.finish_sec))
        {
            loop {
                critical.push(transfers[idx].clone());
                if let Some(p) = predecessor[idx] {
                    idx = p;
                } else {
                    break;
                }
            }
            critical.reverse();
        }
        let total = byte_by_link
            .iter()
            .try_fold(0u64, |acc, x| acc.checked_add(*x).ok_or(SimError::Overflow))?;
        Ok(ResultSet {
            algorithm,
            completion_time_sec: completion,
            total_bytes_sent: total,
            critical_path: critical,
            links,
            schedule: transfers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring_byte_accounting_and_tree_comparison_are_deterministic() {
        let s: Scenario =
            serde_json::from_str(include_str!("../scenarios/fixed-topology.json")).unwrap();
        let a = s.simulate().unwrap();
        let b = s.simulate().unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        let ring = a
            .results
            .iter()
            .find(|r| r.algorithm == Algorithm::Ring)
            .unwrap();
        assert_eq!(
            ring.total_bytes_sent,
            2 * (s.devices.len() as u64 - 1) * s.tensor_bytes
        );
        assert!(a.results.iter().any(|r| r.algorithm == Algorithm::Tree));
        assert!(a.comparison.ring_over_tree_speedup.is_some());
    }
    #[test]
    fn disconnected_topology_fails_with_route_error() {
        let s = Scenario {
            devices: vec!["a".into(), "b".into()],
            links: vec![],
            tensor_bytes: 1,
            algorithms: vec![Algorithm::Ring],
        };
        assert!(matches!(s.simulate(), Err(SimError::NoRoute(_, _))));
    }
}
