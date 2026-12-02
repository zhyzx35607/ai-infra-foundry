use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

pub const MAX_CONSUMERS: usize = 10_000;
pub const MAX_PARTITIONS: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Partition {
    pub topic: String,
    pub partition: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Consumer {
    pub id: String,
    #[serde(default = "default_capacity")]
    pub capacity: usize,
    #[serde(default)]
    pub available: bool,
}

fn default_capacity() -> usize {
    1
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Range,
    RoundRobin,
    #[default]
    Sticky,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub consumers: Vec<Consumer>,
    pub partitions: Vec<Partition>,
    #[serde(default)]
    pub previous: Vec<Assignment>,
    #[serde(default)]
    pub joins: Vec<Consumer>,
    #[serde(default)]
    pub leaves: Vec<String>,
    #[serde(default)]
    pub unavailable: Vec<String>,
    #[serde(default)]
    pub strategies: Vec<Strategy>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Assignment {
    pub topic: String,
    pub partition: u32,
    pub consumer: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ConsumerLoad {
    pub consumer: String,
    pub partitions: usize,
    pub target: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub moved_partitions: usize,
    pub movement_rate: f64,
    pub imbalance: usize,
    pub assignment_gaps: usize,
    pub disruption: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Plan {
    pub strategy: Strategy,
    pub assignment: Vec<Assignment>,
    pub loads: Vec<ConsumerLoad>,
    pub metrics: Metrics,
}

pub fn plan(request: &Request) -> Result<Vec<Plan>, Box<dyn Error>> {
    if request.consumers.len() + request.joins.len() > MAX_CONSUMERS
        || request.partitions.len() > MAX_PARTITIONS
    {
        return Err("scenario exceeds configured bounds".into());
    }
    let mut consumers = BTreeMap::new();
    for consumer in request.consumers.iter().chain(&request.joins) {
        if consumer.id.is_empty()
            || consumer.capacity == 0
            || consumers
                .insert(consumer.id.clone(), consumer.clone())
                .is_some()
        {
            return Err("consumer ids must be unique and capacity must be positive".into());
        }
    }
    for id in &request.leaves {
        if consumers.remove(id).is_none() {
            return Err(format!("unknown leaving consumer {id}").into());
        }
    }
    for id in &request.unavailable {
        if !consumers.contains_key(id) {
            return Err(format!("unknown unavailable consumer {id}").into());
        }
    }
    let unavailable: BTreeSet<_> = request.unavailable.iter().cloned().collect();
    let active: Vec<_> = consumers
        .values()
        .filter(|c| c.available && !unavailable.contains(&c.id))
        .cloned()
        .collect();
    let mut partitions = request.partitions.clone();
    partitions.sort();
    if partitions.len() > MAX_PARTITIONS
        || partitions.iter().any(|p| p.topic.is_empty())
        || partitions.windows(2).any(|w| w[0] == w[1])
    {
        return Err("partitions must have unique identities and nonempty topics".into());
    }
    let known: BTreeSet<_> = partitions.iter().cloned().collect();
    let mut old = BTreeMap::new();
    for assignment in &request.previous {
        let key = Partition {
            topic: assignment.topic.clone(),
            partition: assignment.partition,
        };
        if !known.contains(&key) || old.insert(key, assignment.consumer.clone()).is_some() {
            return Err("previous assignments must refer to unique known partitions".into());
        }
    }
    let strategies = if request.strategies.is_empty() {
        vec![Strategy::Range, Strategy::RoundRobin, Strategy::Sticky]
    } else {
        request.strategies.clone()
    };
    let mut plans = Vec::new();
    for strategy in strategies {
        let assignment = assign(&partitions, &active, &old, strategy);
        let counts: BTreeMap<_, usize> = active
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    assignment.iter().filter(|a| a.consumer == c.id).count(),
                )
            })
            .collect();
        let targets = weighted_targets(&active, partitions.len());
        let loads = active
            .iter()
            .map(|c| ConsumerLoad {
                consumer: c.id.clone(),
                partitions: counts[&c.id],
                target: targets[&c.id],
            })
            .collect();
        let moved = assignment
            .iter()
            .filter(|a| {
                old.get(&Partition {
                    topic: a.topic.clone(),
                    partition: a.partition,
                })
                .is_some_and(|previous| previous != &a.consumer)
            })
            .count();
        let gaps = partitions.len().saturating_sub(assignment.len());
        let imbalance = if active.is_empty() {
            0
        } else {
            counts.values().max().unwrap() - counts.values().min().unwrap()
        };
        plans.push(Plan {
            strategy,
            assignment,
            loads,
            metrics: Metrics {
                moved_partitions: moved,
                movement_rate: moved as f64 / partitions.len().max(1) as f64,
                imbalance,
                assignment_gaps: gaps,
                disruption: moved + gaps,
            },
        });
    }
    Ok(plans)
}

fn weighted_targets(consumers: &[Consumer], partitions: usize) -> BTreeMap<String, usize> {
    if consumers.is_empty() {
        return BTreeMap::new();
    }
    let total: usize = consumers.iter().map(|c| c.capacity).sum();
    let mut result = BTreeMap::new();
    let mut fractions = Vec::new();
    let mut assigned = 0;
    for c in consumers {
        let product = partitions.saturating_mul(c.capacity);
        let base = product / total;
        assigned += base;
        result.insert(c.id.clone(), base);
        fractions.push((product % total, c.id.clone()));
    }
    fractions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, id) in fractions.into_iter().take(partitions - assigned) {
        *result.get_mut(&id).unwrap() += 1;
    }
    result
}

fn assign(
    partitions: &[Partition],
    consumers: &[Consumer],
    old: &BTreeMap<Partition, String>,
    strategy: Strategy,
) -> Vec<Assignment> {
    if consumers.is_empty() {
        return Vec::new();
    }
    let targets = weighted_targets(consumers, partitions.len());
    let mut result = Vec::new();
    match strategy {
        Strategy::Range => {
            let mut offset = 0;
            for consumer in consumers {
                for partition in partitions.iter().skip(offset).take(targets[&consumer.id]) {
                    result.push(to_assignment(partition, &consumer.id));
                }
                offset += targets[&consumer.id];
            }
        }
        Strategy::RoundRobin => {
            for (index, partition) in partitions.iter().enumerate() {
                let mut slot = index;
                for consumer in consumers {
                    if slot < targets[&consumer.id] {
                        result.push(to_assignment(partition, &consumer.id));
                        break;
                    }
                    slot -= targets[&consumer.id];
                }
            }
        }
        Strategy::Sticky => {
            let mut remaining = targets.clone();
            for partition in partitions {
                if let Some(owner) = old
                    .get(partition)
                    .filter(|id| remaining.get(*id).is_some_and(|count| *count > 0))
                {
                    *remaining.get_mut(owner).unwrap() -= 1;
                    result.push(to_assignment(partition, owner));
                }
            }
            let assigned: BTreeSet<_> = result
                .iter()
                .map(|a| (a.topic.clone(), a.partition))
                .collect();
            let mut free = partitions
                .iter()
                .filter(|p| !assigned.contains(&(p.topic.clone(), p.partition)));
            for consumer in consumers {
                for _ in 0..remaining[&consumer.id] {
                    if let Some(partition) = free.next() {
                        result.push(to_assignment(partition, &consumer.id));
                    }
                }
            }
        }
    }
    result.sort();
    result
}

fn to_assignment(partition: &Partition, consumer: &str) -> Assignment {
    Assignment {
        topic: partition.topic.clone(),
        partition: partition.partition,
        consumer: consumer.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario() -> Request {
        Request {
            consumers: vec![
                Consumer {
                    id: "a".into(),
                    capacity: 1,
                    available: true,
                },
                Consumer {
                    id: "b".into(),
                    capacity: 1,
                    available: true,
                },
            ],
            partitions: (0..6)
                .map(|partition| Partition {
                    topic: "orders".into(),
                    partition,
                })
                .collect(),
            previous: vec![],
            joins: vec![],
            leaves: vec![],
            unavailable: vec![],
            strategies: vec![],
        }
    }
    #[test]
    fn strategies_are_deterministic_and_cover_partitions() {
        let r = scenario();
        let first = plan(&r).unwrap();
        assert_eq!(first, plan(&r).unwrap());
        assert!(first
            .iter()
            .all(|p| p.assignment.len() == 6 && p.metrics.assignment_gaps == 0));
    }
    #[test]
    fn sticky_retains_survivors_and_reports_leave_and_join_movement() {
        let mut r = scenario();
        r.previous = (0..6)
            .map(|partition| Assignment {
                topic: "orders".into(),
                partition,
                consumer: if partition < 3 {
                    "a".into()
                } else {
                    "b".into()
                },
            })
            .collect();
        r.leaves.push("b".into());
        r.joins.push(Consumer {
            id: "c".into(),
            capacity: 1,
            available: true,
        });
        r.strategies = vec![Strategy::Sticky];
        let p = &plan(&r).unwrap()[0];
        assert_eq!(p.metrics.moved_partitions, 3);
        assert_eq!(p.metrics.assignment_gaps, 0);
        assert_eq!(p.assignment.iter().filter(|a| a.consumer == "a").count(), 3);
    }
    #[test]
    fn unavailable_members_are_excluded_and_empty_active_set_reports_gaps() {
        let mut r = scenario();
        r.unavailable = vec!["a".into(), "b".into()];
        let p = &plan(&r).unwrap()[0];
        assert!(p.assignment.is_empty());
        assert_eq!(p.metrics.assignment_gaps, 6);
    }
}
