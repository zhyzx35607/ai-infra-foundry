use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, error::Error};

pub const MAX_PARTITIONS: usize = 100_000;
pub const MAX_CONSUMERS: usize = 10_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Partition { pub topic: String, pub partition: u32, #[serde(default)] pub locality: Option<String> }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Consumer { pub id: String, #[serde(default = "one")] pub capacity: u32, #[serde(default)] pub locality: Option<String> }
fn one() -> u32 { 1 }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub topics: BTreeMap<String, u32>,
    #[serde(default)] pub partition_locality: BTreeMap<String, BTreeMap<u32, String>>,
    pub consumers: Vec<Consumer>,
    #[serde(default)] pub previous: Vec<AssignmentEntry>,
    #[serde(default = "default_strategy")] pub strategy: Strategy,
}
fn default_strategy() -> Strategy { Strategy::Incremental }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy { Range, RoundRobin, Incremental }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Diagnostics { pub partition_count: usize, pub assigned: usize, pub unassigned: Vec<Partition>, pub movements: usize, pub load_skew: f64, pub overloaded_consumers: Vec<String> }
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Plan { pub strategy: Strategy, pub assignment: Vec<AssignmentEntry>, pub diagnostics: Diagnostics }
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AssignmentEntry { pub partition: Partition, pub consumer: String }

impl Request {
    pub fn validate(&self, max_partitions: usize, max_consumers: usize) -> Result<Vec<Partition>, Box<dyn Error>> {
        if self.topics.len() > 10_000 { return Err("too many topics".into()); }
        if self.consumers.len() > max_consumers || self.consumers.len() > MAX_CONSUMERS { return Err("consumer limit exceeded".into()); }
        if self.topics.keys().any(|s| s.is_empty()) || self.consumers.iter().any(|c| c.id.is_empty() || c.capacity == 0) { return Err("topic and consumer ids must be nonempty; capacity must be positive".into()); }
        let mut ids = BTreeSet::new();
        if self.consumers.iter().any(|c| !ids.insert(&c.id)) { return Err("consumer ids must be unique".into()); }
        let count = self.topics.values().try_fold(0usize, |n, &v| n.checked_add(v as usize).ok_or("partition count overflow"))?;
        if count > max_partitions || count > MAX_PARTITIONS { return Err("partition limit exceeded".into()); }
        let mut partitions = Vec::with_capacity(count);
        for (topic, n) in &self.topics { for partition in 0..*n { partitions.push(Partition { topic: topic.clone(), partition, locality: self.partition_locality.get(topic).and_then(|labels| labels.get(&partition)).cloned() }); } }
        let mut previous_partitions = BTreeSet::new();
        if self.previous.iter().any(|entry| !partitions.contains(&entry.partition) || !ids.contains(&entry.consumer) || !previous_partitions.insert(&entry.partition)) { return Err("previous assignment contains duplicate or unknown partition or consumer".into()); }
        Ok(partitions)
    }
}

pub fn plan(req: &Request, max_partitions: usize, max_consumers: usize) -> Result<Plan, Box<dyn Error>> {
    let partitions = req.validate(max_partitions, max_consumers)?;
    let previous: BTreeMap<_, _> = req.previous.iter().map(|e| (e.partition.clone(), e.consumer.clone())).collect();
    let mut consumers = req.consumers.clone(); consumers.sort_by(|a,b| a.id.cmp(&b.id));
    let mut assignment = BTreeMap::new();
    if !consumers.is_empty() {
        match req.strategy {
            Strategy::Range => {
                let mut pos = 0;
                for c in &consumers { let quota = (partitions.len() + consumers.len() - 1) / consumers.len(); for p in partitions.iter().skip(pos).take(quota) { assignment.insert(p.clone(), c.id.clone()); } pos += quota; }
            }
            Strategy::RoundRobin => for (i,p) in partitions.iter().enumerate() { assignment.insert(p.clone(), consumers[i % consumers.len()].id.clone()); },
            Strategy::Incremental => {
                let mut load: BTreeMap<String, usize> = consumers.iter().map(|c| (c.id.clone(), 0)).collect();
                // Keep old owners first, subject to a deterministic weighted target capacity.
                let total_capacity: usize = consumers.iter().map(|c| c.capacity as usize).sum();
                let targets: BTreeMap<String, usize> = consumers.iter().map(|c| (c.id.clone(), partitions.len().saturating_mul(c.capacity as usize) / total_capacity.max(1))).collect();
                for p in &partitions { if let Some(owner) = previous.get(p) { let l = load.get_mut(owner).expect("validated owner"); if *l < targets[owner] { *l += 1; assignment.insert(p.clone(), owner.clone()); } } }
                for p in &partitions { if assignment.contains_key(p) { continue; }
                    let owner = consumers.iter().min_by(|a,b| {
                        let la = load[&a.id] as u128; let lb = load[&b.id] as u128;
                        (la * b.capacity as u128).cmp(&(lb * a.capacity as u128)).then_with(|| locality_penalty(p, a).cmp(&locality_penalty(p,b))).then_with(|| a.id.cmp(&b.id))
                    }).expect("nonempty consumers");
                    *load.get_mut(&owner.id).expect("known consumer") += 1; assignment.insert(p.clone(), owner.id.clone());
                }
            }
        }
    }
    let unassigned: Vec<_> = partitions.iter().filter(|p| !assignment.contains_key(*p)).cloned().collect();
    let mut loads: BTreeMap<String, usize> = consumers.iter().map(|c| (c.id.clone(),0)).collect();
    for id in assignment.values() { *loads.get_mut(id).expect("assigned consumer exists") += 1; }
    let weighted: Vec<f64> = consumers.iter().map(|c| loads[&c.id] as f64 / c.capacity as f64).collect();
    let max = weighted.iter().copied().fold(0.0, f64::max); let min = weighted.iter().copied().fold(max, f64::min);
    let overloaded_consumers = consumers.iter().filter(|c| loads[&c.id] > (partitions.len() as f64 * c.capacity as f64 / consumers.iter().map(|x| x.capacity as f64).sum::<f64>().max(1.0)).ceil() as usize).map(|c| c.id.clone()).collect();
    let movements = assignment.iter().filter(|(p, owner)| previous.get(*p).is_some_and(|old| old != *owner)).count();
    let assignment = assignment.into_iter().map(|(partition, consumer)| AssignmentEntry { partition, consumer }).collect();
    Ok(Plan { strategy: req.strategy, assignment, diagnostics: Diagnostics { partition_count: partitions.len(), assigned: partitions.len()-unassigned.len(), unassigned, movements, load_skew: max-min, overloaded_consumers } })
}
fn locality_penalty(p: &Partition, c: &Consumer) -> u8 { u8::from(p.locality.is_some() && p.locality != c.locality) }

pub fn plan_jsonl_line(args: &[String], line: &str) -> Result<Plan, Box<dyn Error>> {
    let value: serde_json::Value = serde_json::from_str(line)?;
    let mut req: Request = serde_json::from_value(value)?;
    let arg = |name: &str, default: usize| -> Result<usize, Box<dyn Error>> { args.windows(2).find(|w| w[0] == name).map(|w| w[1].parse().map_err(|e| Box::new(e) as Box<dyn Error>)).unwrap_or(Ok(default)) };
    if let Some(v) = args.windows(2).find(|w| w[0] == "--strategy") { req.strategy = serde_json::from_value(serde_json::Value::String(v[1].clone()))?; }
    plan(&req, arg("--max-partitions", MAX_PARTITIONS)?, arg("--max-consumers", MAX_CONSUMERS)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(strategy: Strategy, consumers: Vec<Consumer>, previous: BTreeMap<Partition,String>) -> Request {
        Request { topics: BTreeMap::from([("t".into(), 8)]), partition_locality: BTreeMap::new(), consumers, previous: previous.into_iter().map(|(partition, consumer)| AssignmentEntry { partition, consumer }).collect(), strategy }
    }
    fn c(id: &str, capacity: u32) -> Consumer { Consumer { id: id.into(), capacity, locality: None } }
    #[test]
    fn membership_change_incremental_is_valid_deterministic_and_moves_less_than_baseline() {
        let old = BTreeMap::from([("t".to_owned(), (0..8).map(|i| (Partition { topic:"t".into(), partition:i, locality:None }, if i%2==0 {"a"} else {"b"}.into())).collect::<Vec<_>>())]);
        let previous: BTreeMap<Partition, String> = old.into_values().flatten().collect();
        let consumers = vec![c("a",1), c("b",1), c("c",1)];
        let incremental = plan(&req(Strategy::Incremental,consumers.clone(),previous.clone()),MAX_PARTITIONS,MAX_CONSUMERS).unwrap();
        let baseline = plan(&req(Strategy::RoundRobin,consumers,previous.clone()),MAX_PARTITIONS,MAX_CONSUMERS).unwrap();
        assert_eq!(incremental, plan(&req(Strategy::Incremental,vec![c("a",1),c("b",1),c("c",1)], previous.clone()),MAX_PARTITIONS,MAX_CONSUMERS).unwrap());
        assert_eq!(incremental.diagnostics.assigned,8);
        assert!(incremental.diagnostics.movements <= baseline.diagnostics.movements);
    }
    #[test]
    fn skewed_capacities_are_respected_and_empty_membership_is_reported() {
        let p = plan(&req(Strategy::Incremental,vec![c("small",1),c("large",3)],BTreeMap::new()),MAX_PARTITIONS,MAX_CONSUMERS).unwrap();
        assert_eq!(p.assignment.iter().filter(|entry| entry.consumer == "large").count(),6);
        let empty = plan(&req(Strategy::RoundRobin,vec![],BTreeMap::new()),MAX_PARTITIONS,MAX_CONSUMERS).unwrap();
        assert_eq!(empty.diagnostics.unassigned.len(),8);
    }
}
