use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PARTITIONS: usize = 100_000;
const MAX_CONSUMERS: usize = 10_000;
const MAX_EVENTS: usize = 10_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub partitions: Vec<String>,
    pub consumers: Vec<Consumer>,
    #[serde(default)]
    pub prior_ownership: BTreeMap<String, String>,
    #[serde(default)]
    pub events: Vec<MembershipEvent>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Consumer {
    pub id: String,
    #[serde(default)]
    pub subscriptions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MembershipEvent {
    pub action: EventAction,
    pub consumer: Consumer,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventAction {
    Join,
    Leave,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Range,
    RoundRobin,
    Sticky,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub step: usize,
    pub event: String,
    pub ownership: BTreeMap<String, String>,
    pub moved: usize,
    pub gaps: Vec<String>,
    pub loads: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u8,
    pub strategy: Strategy,
    pub snapshots: Vec<Snapshot>,
    pub total_movement: usize,
    pub convergence_steps: usize,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.partitions.len() > MAX_PARTITIONS
            || self.consumers.len() > MAX_CONSUMERS
            || self.events.len() > MAX_EVENTS
        {
            return Err("workload exceeds supported limits".into());
        }
        let partitions: BTreeSet<_> = self.partitions.iter().collect();
        if partitions.len() != self.partitions.len()
            || self
                .partitions
                .iter()
                .any(|partition| partition.trim().is_empty())
        {
            return Err("partitions must be unique and non-empty".into());
        }
        validate_consumers(&self.consumers)?;
        if self.consumers.iter().any(|consumer| {
            consumer
                .subscriptions
                .iter()
                .any(|subscription| subscription != "*" && !partitions.contains(&subscription))
        }) {
            return Err("consumer subscribes to an unknown partition".into());
        }
        validate_ownership(&self.prior_ownership, &partitions, &self.consumers)?;

        let mut members: BTreeMap<String, Consumer> = self
            .consumers
            .iter()
            .cloned()
            .map(|consumer| (consumer.id.clone(), consumer))
            .collect();
        for event in &self.events {
            match event.action {
                EventAction::Join => {
                    validate_consumer(&event.consumer)?;
                    if event.consumer.subscriptions.iter().any(|subscription| {
                        subscription != "*" && !partitions.contains(&subscription)
                    }) {
                        return Err(format!(
                            "consumer {} subscribes to an unknown partition",
                            event.consumer.id
                        ));
                    }
                    if members.contains_key(&event.consumer.id) {
                        return Err(format!("joining existing consumer {}", event.consumer.id));
                    }
                    if members.len() == MAX_CONSUMERS {
                        return Err("membership exceeds supported consumer limit".into());
                    }
                    members.insert(event.consumer.id.clone(), event.consumer.clone());
                }
                EventAction::Leave => {
                    if !event.consumer.id.trim().is_empty()
                        && members.remove(&event.consumer.id).is_some()
                    {
                        continue;
                    }
                    return Err(format!("leaving unknown consumer {}", event.consumer.id));
                }
            }
        }
        Ok(())
    }
}

fn validate_consumers(consumers: &[Consumer]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for consumer in consumers {
        validate_consumer(consumer)?;
        if !ids.insert(&consumer.id) {
            return Err("consumer ids must be unique".into());
        }
    }
    Ok(())
}

fn validate_consumer(consumer: &Consumer) -> Result<(), String> {
    if consumer.id.trim().is_empty() {
        return Err("consumer ids must be non-empty".into());
    }
    if consumer
        .subscriptions
        .iter()
        .any(|topic| topic.trim().is_empty())
    {
        return Err(format!(
            "consumer {} has an empty subscription",
            consumer.id
        ));
    }
    Ok(())
}

fn validate_ownership(
    ownership: &BTreeMap<String, String>,
    partitions: &BTreeSet<&String>,
    consumers: &[Consumer],
) -> Result<(), String> {
    let ids: BTreeSet<_> = consumers.iter().map(|consumer| &consumer.id).collect();
    if ownership
        .iter()
        .any(|(partition, owner)| !partitions.contains(partition) || !ids.contains(owner))
    {
        return Err("prior ownership references unknown partition or consumer".into());
    }
    Ok(())
}

fn eligible<'a>(partition: &str, consumers: &'a [Consumer]) -> Vec<&'a Consumer> {
    consumers
        .iter()
        .filter(|consumer| {
            consumer.subscriptions.is_empty()
                || consumer
                    .subscriptions
                    .iter()
                    .any(|subscription| subscription == "*" || subscription == partition)
        })
        .collect()
}

pub fn simulate(workload: &Workload, strategy: Strategy) -> Result<Report, String> {
    workload.validate()?;
    let mut members = workload.consumers.clone();
    let initial_ownership = workload.prior_ownership.clone();
    let mut snapshots = Vec::with_capacity(workload.events.len() + 1);
    let mut total_movement = 0;
    let mut states = vec![("initial".to_string(), members.clone())];

    for (index, event) in workload.events.iter().enumerate() {
        match event.action {
            EventAction::Join => members.push(event.consumer.clone()),
            EventAction::Leave => {
                members.retain(|consumer| consumer.id != event.consumer.id);
            }
        }
        states.push((format!("event_{}", index + 1), members.clone()));
    }

    let mut prior_snapshot = BTreeMap::new();
    for (step, (event, members)) in states.into_iter().enumerate() {
        let prior = if step == 0 {
            &initial_ownership
        } else {
            &prior_snapshot
        };
        let ownership = assign(&workload.partitions, &members, prior, strategy);
        let moved = ownership
            .iter()
            .filter(|(partition, owner)| {
                prior
                    .get(*partition)
                    .is_some_and(|previous_owner| previous_owner != *owner)
            })
            .count();
        total_movement += moved;
        let gaps = workload
            .partitions
            .iter()
            .filter(|partition| !ownership.contains_key(*partition))
            .cloned()
            .collect();
        let mut loads: BTreeMap<String, usize> = members
            .iter()
            .map(|consumer| (consumer.id.clone(), 0))
            .collect();
        for owner in ownership.values() {
            *loads.entry(owner.clone()).or_default() += 1;
        }
        snapshots.push(Snapshot {
            step,
            event,
            ownership,
            moved,
            gaps,
            loads,
        });
        prior_snapshot = snapshots.last().unwrap().ownership.clone();
    }

    Ok(Report {
        schema_version: 1,
        strategy,
        convergence_steps: snapshots.len(),
        snapshots,
        total_movement,
    })
}

fn assign(
    partitions: &[String],
    consumers: &[Consumer],
    prior: &BTreeMap<String, String>,
    strategy: Strategy,
) -> BTreeMap<String, String> {
    let mut ownership = BTreeMap::new();
    let mut candidates: Vec<_> = partitions.iter().collect();
    candidates.sort();

    if strategy == Strategy::Sticky {
        for partition in &candidates {
            if let Some(owner) = prior.get(*partition) {
                if eligible(partition, consumers)
                    .iter()
                    .any(|consumer| &consumer.id == owner)
                {
                    ownership.insert((*partition).clone(), owner.clone());
                }
            }
        }
    }

    let mut counts: BTreeMap<String, usize> = consumers
        .iter()
        .map(|consumer| {
            let count = ownership
                .values()
                .filter(|owner| *owner == &consumer.id)
                .count();
            (consumer.id.clone(), count)
        })
        .collect();
    let mut round_robin_cursors: BTreeMap<Vec<String>, usize> = BTreeMap::new();

    for partition in candidates {
        if ownership.contains_key(partition) {
            continue;
        }
        let eligible_consumers = eligible(partition, consumers);
        if eligible_consumers.is_empty() {
            continue;
        }
        let chosen = match strategy {
            Strategy::Range => {
                let mut topic_partitions: Vec<_> = partitions
                    .iter()
                    .filter(|candidate| {
                        eligible(candidate, consumers)
                            .iter()
                            .map(|consumer| consumer.id.clone())
                            .collect::<Vec<_>>()
                            == eligible_consumers
                                .iter()
                                .map(|consumer| consumer.id.clone())
                                .collect::<Vec<_>>()
                    })
                    .collect();
                topic_partitions.sort();
                let index = topic_partitions
                    .iter()
                    .position(|candidate| *candidate == partition)
                    .unwrap_or(0);
                let owner_index =
                    (index * eligible_consumers.len()) / topic_partitions.len().max(1);
                eligible_consumers[owner_index.min(eligible_consumers.len() - 1)]
            }
            Strategy::RoundRobin => {
                let key: Vec<_> = eligible_consumers
                    .iter()
                    .map(|consumer| consumer.id.clone())
                    .collect();
                let cursor = round_robin_cursors.entry(key).or_default();
                let chosen = eligible_consumers[*cursor % eligible_consumers.len()];
                *cursor += 1;
                chosen
            }
            Strategy::Sticky => *eligible_consumers
                .iter()
                .min_by_key(|consumer| (counts[&consumer.id], consumer.id.as_str()))
                .expect("eligible candidates are non-empty"),
        };
        ownership.insert(partition.clone(), chosen.id.clone());
        *counts.entry(chosen.id.clone()).or_default() += 1;
    }
    ownership
}

pub fn generated(partitions: usize, consumers: usize, seed: u64) -> Workload {
    let partitions: Vec<_> = (0..partitions)
        .map(|index| format!("p{index:04}"))
        .collect();
    let consumers: Vec<_> = (0..consumers)
        .map(|index| Consumer {
            id: format!("c{index:03}"),
            subscriptions: Vec::new(),
        })
        .collect();
    let mut state = seed;
    let mut prior_ownership = BTreeMap::new();
    if !consumers.is_empty() {
        for partition in &partitions {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            prior_ownership.insert(
                partition.clone(),
                consumers[(state as usize) % consumers.len()].id.clone(),
            );
        }
    }
    Workload {
        partitions,
        consumers,
        prior_ownership,
        events: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strategies_respect_subscriptions_and_membership_events() {
        let mut workload = generated(6, 2, 7);
        workload.prior_ownership.clear();
        workload.partitions = (0..6).map(|index| format!("p{index:03}")).collect();
        workload.consumers[0].subscriptions = vec!["p000".into(), "p001".into()];
        workload.events.push(MembershipEvent {
            action: EventAction::Join,
            consumer: Consumer {
                id: "c002".into(),
                subscriptions: Vec::new(),
            },
        });
        for strategy in [Strategy::Range, Strategy::RoundRobin, Strategy::Sticky] {
            let report = simulate(&workload, strategy).unwrap();
            let final_state = report.snapshots.last().unwrap();
            assert!(final_state
                .ownership
                .iter()
                .all(|(partition, owner)| { partition != "p002" || owner != "c000" }));
            assert!(final_state.gaps.is_empty());
            assert_eq!(report.convergence_steps, 2);
        }
    }

    #[test]
    fn rejects_invalid_initial_state_and_event_sequences() {
        let mut workload = generated(2, 1, 0);
        workload
            .prior_ownership
            .insert("missing".into(), "c000".into());
        assert!(workload.validate().is_err());

        workload = generated(2, 1, 0);
        workload.events.push(MembershipEvent {
            action: EventAction::Leave,
            consumer: Consumer {
                id: "unknown".into(),
                subscriptions: Vec::new(),
            },
        });
        assert!(workload.validate().is_err());
    }

    #[test]
    fn movement_counts_reassignments_from_previous_snapshot() {
        let mut workload = generated(4, 1, 1);
        workload.events.push(MembershipEvent {
            action: EventAction::Join,
            consumer: Consumer {
                id: "c001".into(),
                subscriptions: Vec::new(),
            },
        });
        let report = simulate(&workload, Strategy::Sticky).unwrap();
        assert_eq!(report.snapshots[0].moved, 0);
        assert_eq!(report.snapshots[1].moved, 0);
    }

    #[test]
    fn range_and_round_robin_are_deterministic_and_balanced() {
        let workload = Workload {
            partitions: vec!["p3".into(), "p1".into(), "p2".into(), "p0".into()],
            consumers: vec![
                Consumer {
                    id: "a".into(),
                    subscriptions: Vec::new(),
                },
                Consumer {
                    id: "b".into(),
                    subscriptions: Vec::new(),
                },
            ],
            prior_ownership: BTreeMap::new(),
            events: Vec::new(),
        };
        let range = simulate(&workload, Strategy::Range).unwrap();
        let round_robin = simulate(&workload, Strategy::RoundRobin).unwrap();
        assert_eq!(range.snapshots[0].ownership["p0"], "a");
        assert_eq!(range.snapshots[0].ownership["p1"], "a");
        assert_eq!(range.snapshots[0].ownership["p2"], "b");
        assert_eq!(round_robin.snapshots[0].loads["a"], 2);
        assert_eq!(round_robin.snapshots[0].loads["b"], 2);
        assert_eq!(
            range.snapshots[0].ownership,
            simulate(&workload, Strategy::Range).unwrap().snapshots[0].ownership
        );
    }

    #[test]
    fn leave_event_reports_partition_movement() {
        let mut workload = generated(6, 2, 5);
        workload.events.push(MembershipEvent {
            action: EventAction::Leave,
            consumer: Consumer {
                id: "c001".into(),
                subscriptions: Vec::new(),
            },
        });
        let report = simulate(&workload, Strategy::Sticky).unwrap();
        assert_eq!(report.snapshots[1].loads.len(), 1);
        assert!(report.snapshots[1].moved > 0);
        assert_eq!(
            report.total_movement,
            report.snapshots.iter().map(|snapshot| snapshot.moved).sum()
        );
    }
}
