use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_SCENARIO_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_EVENTS: usize = 100_000;
pub const MAX_PARTITIONS: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct TopicPartition {
    pub topic: String,
    pub partition: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    #[serde(default = "one")]
    pub capacity: u32,
}
fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub partitions: Vec<TopicPartition>,
    #[serde(default)]
    pub members: Vec<Member>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Range,
    RoundRobin,
    Sticky,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Join { member: Member },
    Leave { member_id: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub version: u32,
    pub at: u64,
    pub duration: u64,
    pub kind: EventKind,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub version: u32,
    pub group: Group,
    pub strategy: Strategy,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Report {
    pub version: u32,
    pub strategy: Strategy,
    pub rebalances: usize,
    pub assignment_churn: usize,
    pub unavailable_partition_ticks: u64,
    pub unassigned_partition_ticks: u64,
    pub max_member_load: usize,
    pub min_member_load: usize,
    pub load_skew: f64,
    pub final_assignment: Vec<Assignment>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Assignment {
    pub partition: TopicPartition,
    pub member_id: String,
}

pub fn read_scenarios<R: BufRead>(reader: R) -> Result<Vec<Scenario>, String> {
    let mut scenarios = Vec::new();
    let mut total = 0usize;
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        total = total
            .checked_add(line.len() + 1)
            .ok_or("scenario input too large")?;
        if total > MAX_SCENARIO_BYTES {
            return Err("scenario input exceeds byte limit".into());
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: Scenario =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        validate_scenario(&value).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        scenarios.push(value);
        if scenarios.iter().map(|s| s.events.len()).sum::<usize>() > MAX_EVENTS {
            return Err("scenario event limit exceeded".into());
        }
    }
    Ok(scenarios)
}

pub fn write_reports<W: Write>(mut writer: W, reports: &[Report]) -> Result<(), String> {
    for report in reports {
        serde_json::to_writer(&mut writer, report).map_err(|e| e.to_string())?;
        writer.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn validate_scenario(s: &Scenario) -> Result<(), String> {
    if s.version != FORMAT_VERSION {
        return Err(format!("unsupported scenario version {}", s.version));
    }
    if s.group.id.is_empty() {
        return Err("group id cannot be empty".into());
    }
    if s.group.partitions.len() > MAX_PARTITIONS {
        return Err("partition limit exceeded".into());
    }
    let mut partitions = BTreeSet::new();
    for p in &s.group.partitions {
        if p.topic.is_empty() {
            return Err("topic cannot be empty".into());
        }
        if !partitions.insert(p) {
            return Err("duplicate topic-partition".into());
        }
    }
    let mut members = BTreeSet::new();
    for m in &s.group.members {
        add_member(&mut members, m)?;
    }
    if s.events.len() > MAX_EVENTS {
        return Err("scenario event limit exceeded".into());
    }
    let mut last_at = 0;
    for e in &s.events {
        if e.version != FORMAT_VERSION {
            return Err(format!("unsupported event version {}", e.version));
        }
        if e.at < last_at {
            return Err("event times must be nondecreasing".into());
        }
        last_at = e.at;
        match &e.kind {
            EventKind::Join { member } => add_member(&mut members, member)?,
            EventKind::Leave { member_id } => {
                if !members.remove(member_id) {
                    return Err(format!("cannot leave unknown member {member_id}"));
                }
            }
        }
    }
    Ok(())
}

fn add_member(members: &mut BTreeSet<String>, member: &Member) -> Result<(), String> {
    if member.id.is_empty() {
        return Err("member id cannot be empty".into());
    }
    if member.capacity == 0 {
        return Err(format!("member {} capacity must be positive", member.id));
    }
    if !members.insert(member.id.clone()) {
        return Err(format!("duplicate member {}", member.id));
    }
    Ok(())
}

pub fn assign(
    strategy: Strategy,
    partitions: &[TopicPartition],
    members: &[Member],
    previous: &BTreeMap<TopicPartition, String>,
) -> BTreeMap<TopicPartition, String> {
    let mut ps = partitions.to_vec();
    ps.sort();
    let mut ms = members.to_vec();
    ms.sort_by(|a, b| a.id.cmp(&b.id));
    let mut result = BTreeMap::new();
    if ms.is_empty() {
        return result;
    }
    match strategy {
        Strategy::Range => {
            let mut by_topic: BTreeMap<String, Vec<TopicPartition>> = BTreeMap::new();
            for p in ps {
                by_topic.entry(p.topic.clone()).or_default().push(p);
            }
            for topic_parts in by_topic.values() {
                let mut offset = 0;
                for (i, m) in ms.iter().enumerate() {
                    let base = topic_parts.len() / ms.len();
                    let count = base + usize::from(i < topic_parts.len() % ms.len());
                    for p in &topic_parts[offset..offset + count] {
                        result.insert(p.clone(), m.id.clone());
                    }
                    offset += count;
                }
            }
        }
        Strategy::RoundRobin => {
            for (i, p) in ps.iter().enumerate() {
                result.insert(p.clone(), ms[i % ms.len()].id.clone());
            }
        }
        Strategy::Sticky => {
            let mut loads: BTreeMap<String, usize> = ms.iter().map(|m| (m.id.clone(), 0)).collect();
            let valid: BTreeSet<_> = ms.iter().map(|m| m.id.as_str()).collect();
            for p in &ps {
                if let Some(owner) = previous.get(p).filter(|o| valid.contains(o.as_str())) {
                    result.insert(p.clone(), owner.clone());
                    *loads.get_mut(owner).unwrap() += 1;
                }
            }
            for p in &ps {
                if result.contains_key(p) {
                    continue;
                }
                let m = ms
                    .iter()
                    .min_by_key(|m| (loads[&m.id], m.id.as_str()))
                    .unwrap();
                result.insert(p.clone(), m.id.clone());
                *loads.get_mut(&m.id).unwrap() += 1;
            }
        }
    }
    result
}

pub fn simulate(scenario: &Scenario, strategy: Strategy) -> Result<Report, String> {
    validate_scenario(scenario)?;
    let mut members = scenario.group.members.clone();
    members.sort_by(|a, b| a.id.cmp(&b.id));
    let mut assignment = assign(
        strategy,
        &scenario.group.partitions,
        &members,
        &BTreeMap::new(),
    );
    let mut last_change = 0u64;
    let mut churn = 0usize;
    let mut unavailable = 0u64;
    let mut unassigned_ticks = 0u64;
    let mut rebalances = 0;
    for event in &scenario.events {
        match &event.kind {
            EventKind::Join { member } => members.push(member.clone()),
            EventKind::Leave { member_id } => members.retain(|m| &m.id != member_id),
        }
        members.sort_by(|a, b| a.id.cmp(&b.id));
        let next = assign(strategy, &scenario.group.partitions, &members, &assignment);
        churn += assignment
            .iter()
            .filter(|(p, owner)| next.get(*p) != Some(*owner))
            .count();
        churn += next.keys().filter(|p| !assignment.contains_key(*p)).count();
        rebalances += 1;
        let end = event.at.saturating_add(event.duration);
        let ticks = end.saturating_sub(last_change);
        unavailable = unavailable.saturating_add(
            (scenario.group.partitions.len() as u64).saturating_mul(event.duration),
        );
        unassigned_ticks = unassigned_ticks.saturating_add(
            (scenario.group.partitions.len().saturating_sub(next.len()) as u64)
                .saturating_mul(ticks),
        );
        assignment = next;
        last_change = end.max(event.at);
    }
    let loads = members
        .iter()
        .map(|m| assignment.values().filter(|id| *id == &m.id).count())
        .collect::<Vec<_>>();
    let max_load = loads.iter().copied().max().unwrap_or(0);
    let min_load = loads.iter().copied().min().unwrap_or(0);
    Ok(Report {
        version: FORMAT_VERSION,
        strategy,
        rebalances,
        assignment_churn: churn,
        unavailable_partition_ticks: unavailable,
        unassigned_partition_ticks: unassigned_ticks,
        max_member_load: max_load,
        min_member_load: min_load,
        load_skew: max_load.saturating_sub(min_load) as f64,
        final_assignment: assignment
            .into_iter()
            .map(|(partition, member_id)| Assignment {
                partition,
                member_id,
            })
            .collect(),
    })
}

pub fn compare(scenario: &Scenario) -> Result<Vec<Report>, String> {
    [Strategy::Range, Strategy::RoundRobin, Strategy::Sticky]
        .iter()
        .map(|s| simulate(scenario, *s))
        .collect()
}

pub fn generate(
    seed: u64,
    partitions: usize,
    members: usize,
    changes: usize,
) -> Result<Scenario, String> {
    if partitions > MAX_PARTITIONS || changes > MAX_EVENTS {
        return Err("generated workload exceeds configured limits".into());
    }
    if members == 0 || members > 10_000 {
        return Err("member count must be in 1..=10000".into());
    }
    let mut rng = seed;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let group_members = (0..members)
        .map(|i| Member {
            id: format!("member-{i:04}"),
            capacity: 1,
        })
        .collect::<Vec<_>>();
    let parts = (0..partitions)
        .map(|i| TopicPartition {
            topic: format!("topic-{:02}", i % 3),
            partition: (i / 3) as u32,
        })
        .collect();
    let mut active: BTreeSet<String> = group_members.iter().map(|m| m.id.clone()).collect();
    let mut events = Vec::new();
    for i in 0..changes {
        let join = active.len() == 1 || (active.len() < members + changes && next() % 2 == 0);
        if join {
            let id = format!("join-{i:04}");
            active.insert(id.clone());
            events.push(Event {
                version: FORMAT_VERSION,
                at: (i as u64 + 1) * 10,
                duration: 2 + next() % 9,
                kind: EventKind::Join {
                    member: Member { id, capacity: 1 },
                },
            });
        } else {
            let id = active
                .iter()
                .nth((next() as usize) % active.len())
                .unwrap()
                .clone();
            active.remove(&id);
            events.push(Event {
                version: FORMAT_VERSION,
                at: (i as u64 + 1) * 10,
                duration: 2 + next() % 9,
                kind: EventKind::Leave { member_id: id },
            });
        }
    }
    Ok(Scenario {
        version: FORMAT_VERSION,
        group: Group {
            id: "generated".into(),
            partitions: parts,
            members: group_members,
        },
        strategy: Strategy::Range,
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strategies_are_deterministic_and_sticky_preserves_valid_ownership() {
        let s = generate(42, 12, 3, 5).unwrap();
        let a = compare(&s).unwrap();
        let b = compare(&s).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        let p = &s.group.partitions;
        let m = &s.group.members;
        let old = assign(Strategy::RoundRobin, p, m, &BTreeMap::new());
        let again = assign(Strategy::Sticky, p, m, &old);
        assert_eq!(old, again);
    }
    #[test]
    fn scenario_jsonl_is_bounded_and_rejects_bad_versions() {
        let s = generate(7, 2, 1, 0).unwrap();
        let line = serde_json::to_string(&s).unwrap();
        assert_eq!(read_scenarios(line.as_bytes()).unwrap().len(), 1);
        let invalid = line.replace("\"version\":1", "\"version\":9");
        assert!(read_scenarios(invalid.as_bytes()).is_err());
    }
}
