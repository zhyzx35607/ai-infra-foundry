use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub name: String,
    pub replay_count: u64,
    pub launch_overhead: f64,
    pub graph_launch_overhead: f64,
    pub instantiate_cost: f64,
    pub update_cost: f64,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub shape_key: String,
    pub execution_cost: f64,
    #[serde(default)]
    pub depends_on: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Scenario {
    pub strategy: String,
    pub total_cost: f64,
    pub per_replay_cost: f64,
    pub break_even_replays: Option<u64>,
    pub graph_variants: usize,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        if self.name.trim().is_empty() {
            return Err("name must not be empty".into());
        }
        for (n, v) in [
            ("launch_overhead", self.launch_overhead),
            ("graph_launch_overhead", self.graph_launch_overhead),
            ("instantiate_cost", self.instantiate_cost),
            ("update_cost", self.update_cost),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(format!("{n} must be finite and nonnegative"));
            }
        }
        let mut ids = BTreeSet::new();
        for x in &self.nodes {
            if x.id.is_empty() || !ids.insert(x.id.clone()) {
                return Err(format!("empty or duplicate node id: {}", x.id));
            }
            if x.shape_key.is_empty() {
                return Err(format!("node {} has empty shape_key", x.id));
            }
            if !x.execution_cost.is_finite() || x.execution_cost < 0.0 {
                return Err(format!(
                    "node {} execution_cost must be finite and nonnegative",
                    x.id
                ));
            }
        }
        let mut degree: BTreeMap<&str, usize> =
            self.nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
        let mut out: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for n in &self.nodes {
            let mut seen = BTreeSet::new();
            for d in &n.depends_on {
                if !ids.contains(d) {
                    return Err(format!("node {} depends on missing node {d}", n.id));
                }
                if d == &n.id || !seen.insert(d) {
                    return Err(format!("node {} has self or duplicate dependency", n.id));
                }
                *degree.get_mut(n.id.as_str()).unwrap() += 1;
                out.entry(d).or_default().push(n.id.as_str());
            }
        }
        let mut q: VecDeque<&str> = degree
            .iter()
            .filter(|(_, v)| **v == 0)
            .map(|(k, _)| *k)
            .collect();
        let mut count = 0;
        while let Some(id) = q.pop_front() {
            count += 1;
            for x in out.get(id).into_iter().flatten() {
                let d = degree.get_mut(x).unwrap();
                *d -= 1;
                if *d == 0 {
                    q.push_back(x)
                }
            }
        }
        if count != self.nodes.len() {
            return Err("dependency graph contains a cycle".into());
        }
        Ok(())
    }
    pub fn compare(&self) -> Result<Vec<Scenario>, String> {
        self.validate()?;
        let work: f64 = self.nodes.iter().map(|n| n.execution_cost).sum();
        let n = self.nodes.len() as f64;
        let r = self.replay_count as f64;
        let eager = r * (work + n * self.launch_overhead);
        let capture = r * (work + self.graph_launch_overhead) + self.instantiate_cost;
        let variants: BTreeSet<&str> = self.nodes.iter().map(|n| n.shape_key.as_str()).collect();
        let v = variants.len();
        let bucket = r * (work + self.graph_launch_overhead) + (v as f64) * self.instantiate_cost;
        let be = if n * self.launch_overhead > self.graph_launch_overhead {
            Some(
                (self.instantiate_cost / (n * self.launch_overhead - self.graph_launch_overhead))
                    .ceil() as u64,
            )
        } else {
            None
        };
        let update = (v.saturating_sub(1) as f64) * self.update_cost;
        Ok(vec![
            sc("eager", eager, r, 0, None),
            sc("captured", capture, r, 1, be),
            sc(
                "shape_bucketed",
                bucket + update,
                r,
                v,
                Some(
                    ((v as f64 * self.instantiate_cost + update)
                        / (n * self.launch_overhead - self.graph_launch_overhead)
                            .max(f64::MIN_POSITIVE))
                    .ceil() as u64,
                ),
            ),
        ])
    }
}
fn sc(name: &str, total: f64, r: f64, v: usize, b: Option<u64>) -> Scenario {
    Scenario {
        strategy: name.into(),
        total_cost: total,
        per_replay_cost: if r == 0.0 { 0.0 } else { total / r },
        break_even_replays: b,
        graph_variants: v,
    }
}
pub fn seeded(seed: u64) -> Workload {
    let mut x = seed.max(1);
    let mut nodes = Vec::new();
    for i in 0..6 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        nodes.push(Node {
            id: format!("n{i}"),
            shape_key: format!("shape{}", x % 3),
            execution_cost: 10.0 + (x % 20) as f64,
            depends_on: if i == 0 {
                vec![]
            } else {
                vec![format!("n{}", i - 1)]
            },
        })
    }
    Workload {
        schema_version: 1,
        name: format!("seed-{seed}"),
        replay_count: 100,
        launch_overhead: 5.0,
        graph_launch_overhead: 1.0,
        instantiate_cost: 100.0,
        update_cost: 10.0,
        nodes,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hand_calculated_break_even() {
        let mut w = seeded(7);
        w.nodes = vec![Node {
            id: "a".into(),
            shape_key: "x".into(),
            execution_cost: 10.0,
            depends_on: vec![],
        }];
        w.launch_overhead = 5.0;
        w.graph_launch_overhead = 1.0;
        w.instantiate_cost = 8.0;
        w.replay_count = 2;
        let s = w.compare().unwrap();
        assert_eq!(s[0].total_cost, 30.0);
        assert_eq!(s[1].total_cost, 30.0);
        assert_eq!(s[1].break_even_replays, Some(2));
    }
    #[test]
    fn rejects_cycle() {
        let mut w = seeded(1);
        w.nodes[0].depends_on = vec!["n5".into()];
        assert!(w.validate().unwrap_err().contains("cycle"));
    }
}
