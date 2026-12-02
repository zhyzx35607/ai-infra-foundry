use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub memory_mb: u64,
    pub compute_units: u32,
    pub isolation_groups: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub id: String,
    pub memory_mb: u64,
    pub compute_units: u32,
    pub duration: u64,
    pub priority: i32,
    pub isolation_group: String,
    pub preemptible: bool,
    pub preemption_cost: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub device: Device,
    pub workloads: Vec<Workload>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    PriorityFirst,
    CostAware,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub status: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub strategy: Strategy,
    pub decisions: Vec<Decision>,
    pub admitted: Vec<String>,
    pub used_memory_mb: u64,
    pub used_compute_units: u32,
    pub memory_utilization: f64,
    pub compute_utilization: f64,
    pub preemption_cost: u64,
    pub fragmentation_cost: u64,
    pub starvation_risk: f64,
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.device.memory_mb == 0 || self.device.compute_units == 0 {
            return Err("device capacities must be positive".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for w in &self.workloads {
            if w.id.is_empty() || !ids.insert(&w.id) {
                return Err("workload IDs must be nonempty and unique".into());
            }
            if w.memory_mb == 0
                || w.compute_units == 0
                || w.duration == 0
                || w.isolation_group.is_empty()
            {
                return Err(format!(
                    "workload {} has invalid demand or isolation group",
                    w.id
                ));
            }
            if w.memory_mb > self.device.memory_mb || w.compute_units > self.device.compute_units { /* valid, reported infeasible */
            }
        }
        if self.device.isolation_groups.is_empty() {
            return Err("device must declare supported isolation groups".into());
        }
        Ok(())
    }
}

pub fn plan(s: &Scenario, strategy: Strategy) -> Result<Plan, String> {
    s.validate()?;
    let mut ws = s.workloads.clone();
    match strategy {
        Strategy::PriorityFirst => {
            ws.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)))
        }
        Strategy::CostAware => ws.sort_by(|a, b| {
            let sa = (a.priority as i64 * 1_000_000)
                - a.preemption_cost as i64
                - (a.memory_mb / 64) as i64;
            let sb = (b.priority as i64 * 1_000_000)
                - b.preemption_cost as i64
                - (b.memory_mb / 64) as i64;
            sb.cmp(&sa).then_with(|| a.id.cmp(&b.id))
        }),
    }
    let mut decisions = Vec::new();
    let mut admitted = Vec::new();
    let mut mem = 0u64;
    let mut compute = 0u32;
    let mut preempt = 0u64;
    let mut fragment = 0u64;
    let mut starved = 0usize;
    for w in ws {
        let reason = if !s.device.isolation_groups.contains(&w.isolation_group) {
            Some("unsupported_isolation_group")
        } else if w.memory_mb > s.device.memory_mb {
            Some("memory_exceeds_device")
        } else if w.compute_units > s.device.compute_units {
            Some("compute_exceeds_device")
        } else if mem.saturating_add(w.memory_mb) > s.device.memory_mb {
            Some("insufficient_memory")
        } else if compute.saturating_add(w.compute_units) > s.device.compute_units {
            Some("insufficient_compute")
        } else {
            None
        };
        if let Some(r) = reason {
            starved += 1;
            decisions.push(Decision {
                id: w.id,
                status: "deferred".into(),
                reason: r.into(),
            });
            continue;
        }
        mem += w.memory_mb;
        compute += w.compute_units;
        preempt += if w.preemptible { w.preemption_cost } else { 0 };
        fragment += (s.device.memory_mb - mem) % 64;
        admitted.push(w.id.clone());
        decisions.push(Decision {
            id: w.id,
            status: "admitted".into(),
            reason: "resources_and_isolation_available".into(),
        });
    }
    let n = s.workloads.len();
    Ok(Plan {
        strategy,
        decisions,
        admitted,
        used_memory_mb: mem,
        used_compute_units: compute,
        memory_utilization: mem as f64 / s.device.memory_mb as f64,
        compute_utilization: compute as f64 / s.device.compute_units as f64,
        preemption_cost: preempt,
        fragmentation_cost: fragment,
        starvation_risk: if n == 0 {
            0.0
        } else {
            starved as f64 / n as f64
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Scenario {
        Scenario {
            device: Device {
                memory_mb: 1000,
                compute_units: 10,
                isolation_groups: vec!["a".into()],
            },
            workloads: vec![
                Workload {
                    id: "large".into(),
                    memory_mb: 800,
                    compute_units: 8,
                    duration: 10,
                    priority: 1,
                    isolation_group: "a".into(),
                    preemptible: false,
                    preemption_cost: 0,
                },
                Workload {
                    id: "small".into(),
                    memory_mb: 300,
                    compute_units: 3,
                    duration: 5,
                    priority: 9,
                    isolation_group: "a".into(),
                    preemptible: true,
                    preemption_cost: 2,
                },
            ],
        }
    }
    #[test]
    fn priority_and_capacity_explanations() {
        let p = plan(&sample(), Strategy::PriorityFirst).unwrap();
        assert_eq!(p.admitted, vec!["small"]);
        assert_eq!(p.decisions[1].reason, "insufficient_memory");
        assert!(p.memory_utilization <= 1.0 && p.compute_utilization <= 1.0);
    }
    #[test]
    fn unsupported_isolation_and_oversize_are_explained() {
        let mut s = sample();
        s.workloads[0].isolation_group = "b".into();
        s.workloads[1].memory_mb = 1100;
        let p = plan(&s, Strategy::CostAware).unwrap();
        assert!(p
            .decisions
            .iter()
            .any(|d| d.reason == "unsupported_isolation_group"));
        assert!(p
            .decisions
            .iter()
            .any(|d| d.reason == "memory_exceeds_device"));
    }
}
