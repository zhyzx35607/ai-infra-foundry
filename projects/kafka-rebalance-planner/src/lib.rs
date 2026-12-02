use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

pub const MAX_BROKERS: usize = 10_000;
pub const MAX_PARTITIONS: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Replica {
    pub topic: String,
    pub partition: u32,
    pub replicas: u16,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Broker {
    pub id: String,
    pub capacity: usize,
    pub rack: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReplicaAssignment {
    pub topic: String,
    pub partition: u32,
    pub broker: String,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Objective {
    Balanced,
    #[default]
    MinimizeMovement,
    RackDiversity,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub brokers: Vec<Broker>,
    pub partitions: Vec<Replica>,
    #[serde(default)]
    pub previous: Vec<ReplicaAssignment>,
    #[serde(default)]
    pub objective: Objective,
    #[serde(default = "default_rack_diversity")]
    pub require_rack_diversity: bool,
}
fn default_rack_diversity() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Violation {
    pub code: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct BrokerLoad {
    pub broker: String,
    pub replicas: usize,
    pub capacity: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Plan {
    pub assignment: Vec<ReplicaAssignment>,
    pub moved_replicas: usize,
    pub broker_loads: Vec<BrokerLoad>,
    pub violations: Vec<Violation>,
}

pub fn plan(req: &Request) -> Result<Plan, Box<dyn Error>> {
    if req.brokers.len() > MAX_BROKERS || req.partitions.len() > MAX_PARTITIONS {
        return Err("cluster exceeds configured bounds".into());
    }
    let mut brokers = BTreeMap::new();
    for b in &req.brokers {
        if b.id.is_empty()
            || b.rack.is_empty()
            || b.capacity == 0
            || brokers.insert(b.id.clone(), b.clone()).is_some()
        {
            return Err(
                "broker ids and racks must be nonempty, ids unique, and capacity positive".into(),
            );
        }
    }
    let mut parts = BTreeSet::new();
    for p in &req.partitions {
        if p.topic.is_empty() || p.replicas == 0 || !parts.insert((p.topic.clone(), p.partition)) {
            return Err(
                "partitions must have unique nonempty topic ids and positive replica counts".into(),
            );
        }
    }
    let mut previous = BTreeMap::new();
    for a in &req.previous {
        if !parts.contains(&(a.topic.clone(), a.partition))
            || !brokers.contains_key(&a.broker)
            || previous
                .insert((a.topic.clone(), a.partition, a.broker.clone()), ())
                .is_some()
        {
            return Err("previous assignment contains unknown or duplicate replica".into());
        }
    }
    let old: BTreeSet<_> = req
        .previous
        .iter()
        .map(|a| ((a.topic.clone(), a.partition), a.broker.clone()))
        .collect();
    let mut assignments = Vec::new();
    let mut loads: BTreeMap<String, usize> = brokers.keys().map(|k| (k.clone(), 0)).collect();
    let total_replicas: usize = req.partitions.iter().map(|p| p.replicas as usize).sum();
    for p in &req.partitions {
        let mut chosen = BTreeSet::new();
        let mut used_racks = BTreeSet::new();
        for _ in 0..p.replicas {
            let candidate = brokers
                .values()
                .filter(|b| !chosen.contains(&b.id))
                .min_by_key(|b| {
                    let diversity_penalty = usize::from(used_racks.contains(&b.rack));
                    let movement_penalty =
                        usize::from(!old.contains(&((p.topic.clone(), p.partition), b.id.clone())));
                    let projected = loads[&b.id] + 1;
                    let balance = projected.saturating_mul(total_replicas.max(1));
                    let target = b.capacity.saturating_mul(total_replicas.max(1));
                    let primary = match req.objective {
                        Objective::MinimizeMovement => {
                            movement_penalty * 1_000_000_000
                                + diversity_penalty * 1_000_000
                                + projected.saturating_mul(1_000_000) / b.capacity
                        }
                        Objective::RackDiversity => {
                            diversity_penalty * 1_000_000_000
                                + movement_penalty * 1_000_000
                                + projected.saturating_mul(1_000_000) / b.capacity
                        }
                        Objective::Balanced => balance.saturating_sub(target),
                    };
                    (
                        primary,
                        diversity_penalty,
                        movement_penalty,
                        projected.saturating_mul(1_000_000) / b.capacity,
                        b.id.clone(),
                    )
                });
            if let Some(b) = candidate {
                chosen.insert(b.id.clone());
                used_racks.insert(b.rack.clone());
                *loads.get_mut(&b.id).unwrap() += 1;
                assignments.push(ReplicaAssignment {
                    topic: p.topic.clone(),
                    partition: p.partition,
                    broker: b.id.clone(),
                });
            }
        }
    }
    assignments.sort();
    let mut violations = Vec::new();
    for (id, b) in &brokers {
        if loads[id] > b.capacity {
            violations.push(Violation {
                code: "capacity_exceeded".into(),
                message: format!(
                    "broker {id} has {} replicas over capacity {}",
                    loads[id], b.capacity
                ),
            });
        }
    }
    for p in &req.partitions {
        let assigned: Vec<_> = assignments
            .iter()
            .filter(|a| a.topic == p.topic && a.partition == p.partition)
            .collect();
        if assigned.len() < p.replicas as usize {
            violations.push(Violation {
                code: "insufficient_brokers".into(),
                message: format!(
                    "{}-{} needs {} distinct brokers, only {} available",
                    p.topic,
                    p.partition,
                    p.replicas,
                    assigned.len()
                ),
            });
        }
        let racks: BTreeSet<_> = assigned.iter().map(|a| &brokers[&a.broker].rack).collect();
        if req.require_rack_diversity && racks.len() < assigned.len() {
            violations.push(Violation {
                code: "rack_diversity".into(),
                message: format!("{}-{} has replicas sharing a rack", p.topic, p.partition),
            });
        }
    }
    let moved_replicas = assignments
        .iter()
        .filter(|a| old.contains(&((a.topic.clone(), a.partition), a.broker.clone())))
        .count();
    let moved_replicas = req
        .previous
        .len()
        .min(total_replicas)
        .saturating_sub(moved_replicas);
    let broker_loads = brokers
        .values()
        .map(|b| BrokerLoad {
            broker: b.id.clone(),
            replicas: loads[&b.id],
            capacity: b.capacity,
        })
        .collect();
    Ok(Plan {
        assignment: assignments,
        moved_replicas,
        broker_loads,
        violations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup(objective: Objective) -> Request {
        Request {
            brokers: vec![
                Broker {
                    id: "a".into(),
                    rack: "r1".into(),
                    capacity: 2,
                },
                Broker {
                    id: "b".into(),
                    rack: "r2".into(),
                    capacity: 2,
                },
                Broker {
                    id: "c".into(),
                    rack: "r3".into(),
                    capacity: 2,
                },
            ],
            partitions: vec![
                Replica {
                    topic: "t".into(),
                    partition: 0,
                    replicas: 2,
                },
                Replica {
                    topic: "t".into(),
                    partition: 1,
                    replicas: 2,
                },
                Replica {
                    topic: "t".into(),
                    partition: 2,
                    replicas: 2,
                },
            ],
            previous: vec![],
            objective,
            require_rack_diversity: true,
        }
    }
    #[test]
    fn deterministic_and_rack_diverse() {
        let r = setup(Objective::Balanced);
        let a = plan(&r).unwrap();
        assert_eq!(a, plan(&r).unwrap());
        assert!(a.violations.is_empty());
        assert_eq!(
            a.broker_loads
                .iter()
                .map(|b| b.replicas)
                .collect::<Vec<_>>(),
            vec![2, 2, 2]
        );
    }
    #[test]
    fn capacity_and_rack_constraints_are_actionable() {
        let mut r = setup(Objective::RackDiversity);
        r.brokers.truncate(1);
        r.partitions[0].replicas = 2;
        let p = plan(&r).unwrap();
        assert!(p.violations.iter().any(|v| v.code == "capacity_exceeded"));
        assert!(p
            .violations
            .iter()
            .any(|v| v.code == "insufficient_brokers"));
    }
}
