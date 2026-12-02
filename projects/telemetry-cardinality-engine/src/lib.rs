use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct Sample {
    pub metric: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub timestamp: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "policy", rename_all = "snake_case")]
pub enum OverflowPolicy {
    Reject,
    Aggregate,
    TopK { k: usize },
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_series: usize,
    pub retention: u64,
    pub max_metrics: usize,
    pub max_dimensions: usize,
    pub attribution_top_k: usize,
    pub overflow: OverflowPolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self { max_series: 10_000, retention: 300, max_metrics: 256, max_dimensions: 128, attribution_top_k: 10, overflow: OverflowPolicy::Reject }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Accepted, Aggregated, Rejected, EvictedAndAccepted }

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub outcome: Outcome,
    pub reason: String,
    pub series_count: usize,
    pub evicted: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Contributor { pub name: String, pub new_series: u64 }

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub observations: u64,
    pub accepted: u64,
    pub aggregated: u64,
    pub rejected: u64,
    pub evicted: u64,
    pub active_series: usize,
    pub max_series: usize,
    pub metrics: Vec<Contributor>,
    pub dimensions: Vec<Contributor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Identity { metric: String, labels: Vec<(String, String)> }

#[derive(Clone, Debug)]
struct Active { last_seen: u64 }

pub struct Engine {
    config: Config,
    active: HashMap<Identity, Active>,
    expiry: VecDeque<(u64, Identity)>,
    metric_growth: BTreeMap<String, u64>,
    dimension_growth: BTreeMap<String, u64>,
    seen_metrics: HashSet<String>,
    counters: Report,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        let limit = config.max_series;
        Self { config, active: HashMap::new(), expiry: VecDeque::new(), metric_growth: BTreeMap::new(), dimension_growth: BTreeMap::new(), seen_metrics: HashSet::new(), counters: Report { observations: 0, accepted: 0, aggregated: 0, rejected: 0, evicted: 0, active_series: 0, max_series: limit, metrics: vec![], dimensions: vec![] } }
    }

    pub fn observe(&mut self, sample: Sample) -> Decision {
        self.counters.observations += 1;
        let evicted = self.expire(sample.timestamp);
        let identity = Identity { metric: sample.metric.clone(), labels: sample.labels.iter().map(|(k,v)| (k.clone(),v.clone())).collect() };
        if let Some(entry) = self.active.get_mut(&identity) {
            entry.last_seen = sample.timestamp;
            self.expiry.push_back((sample.timestamp, identity));
            return self.decision(Outcome::Accepted, "existing_series", evicted);
        }
        if self.active.len() < self.config.max_series {
            self.admit(identity, &sample);
            return self.decision(if evicted > 0 { Outcome::EvictedAndAccepted } else { Outcome::Accepted }, if evicted > 0 { "retention_eviction" } else { "within_budget" }, evicted);
        }
        match self.config.overflow.clone() {
            OverflowPolicy::Reject => { self.counters.rejected += 1; self.decision(Outcome::Rejected, "series_budget_exceeded", evicted) }
            OverflowPolicy::Aggregate => { self.counters.aggregated += 1; self.decision(Outcome::Aggregated, "overflow_aggregated", evicted) }
            OverflowPolicy::TopK { k } => {
                let metric_count = self.active.keys().filter(|x| x.metric == sample.metric).count();
                if metric_count >= k {
                    self.counters.rejected += 1;
                    self.decision(Outcome::Rejected, "topk_admission_denied", evicted)
                } else if let Some(victim) = self.active.keys().filter(|x| x.metric != sample.metric).max_by(|a, b| a.metric.cmp(&b.metric).then_with(|| a.labels.cmp(&b.labels))).cloned() {
                    self.active.remove(&victim);
                    self.counters.evicted += 1;
                    self.admit(identity, &sample);
                    self.decision(Outcome::EvictedAndAccepted, "topk_replaced_other_metric", evicted + 1)
                } else {
                    self.counters.rejected += 1;
                    self.decision(Outcome::Rejected, "topk_budget_exceeded", evicted)
                }
            }
        }
    }

    fn admit(&mut self, identity: Identity, sample: &Sample) {
        *self.metric_growth.entry(sample.metric.clone()).or_default() += 1;
        if self.seen_metrics.insert(sample.metric.clone()) && self.seen_metrics.len() > self.config.max_metrics {
            if let Some(key) = self.seen_metrics.iter().max().cloned() { self.seen_metrics.remove(&key); }
        }
        for key in sample.labels.keys() {
            let entry = self.dimension_growth.entry(key.clone()).or_default();
            *entry += 1;
            if self.dimension_growth.len() > self.config.max_dimensions {
                if let Some(drop_key) = self.dimension_growth.keys().next_back().cloned() { self.dimension_growth.remove(&drop_key); }
            }
        }
        self.expiry.push_back((sample.timestamp, identity.clone()));
        self.active.insert(identity, Active { last_seen: sample.timestamp });
        self.counters.accepted += 1;
    }

    fn expire(&mut self, now: u64) -> usize {
        let cutoff = now.saturating_sub(self.config.retention);
        let mut removed = 0;
        while self.expiry.front().is_some_and(|(time, _)| *time < cutoff) {
            let (time, id) = self.expiry.pop_front().expect("front checked");
            if self.active.get(&id).is_some_and(|entry| entry.last_seen == time) {
                self.active.remove(&id);
                removed += 1;
            }
        }
        self.counters.evicted += removed as u64;
        removed
    }

    fn decision(&self, outcome: Outcome, reason: &str, evicted: usize) -> Decision {
        Decision { outcome, reason: reason.into(), series_count: self.active.len(), evicted }
    }

    pub fn report(&self) -> Report {
        let mut report = self.counters.clone();
        report.active_series = self.active.len();
        report.metrics = top(&self.metric_growth, self.config.attribution_top_k);
        report.dimensions = top(&self.dimension_growth, self.config.attribution_top_k);
        report
    }
}

fn top(map: &BTreeMap<String, u64>, limit: usize) -> Vec<Contributor> {
    let mut values: Vec<_> = map.iter().map(|(name, new_series)| Contributor { name: name.clone(), new_series: *new_series }).collect();
    values.sort_by(|a,b| b.new_series.cmp(&a.new_series).then_with(|| a.name.cmp(&b.name)));
    values.truncate(limit);
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(id: usize, timestamp: u64) -> Sample {
        Sample { metric: "requests".into(), labels: BTreeMap::from([("pod".into(), format!("p{id}")), ("zone".into(), "west".into())]), timestamp }
    }
    #[test]
    fn enforces_bounds_retention_and_policy_reasons() {
        for (policy, expected) in [(OverflowPolicy::Reject, Outcome::Rejected), (OverflowPolicy::Aggregate, Outcome::Aggregated), (OverflowPolicy::TopK { k: 1 }, Outcome::Rejected)] {
            let mut engine = Engine::new(Config { max_series: 1, retention: 5, max_metrics: 8, max_dimensions: 8, attribution_top_k: 4, overflow: policy });
            assert_eq!(engine.observe(sample(1, 1)).outcome, Outcome::Accepted);
            let decision = engine.observe(sample(2, 2));
            assert_eq!(decision.outcome, expected);
            assert!(!decision.reason.is_empty());
            assert!(decision.series_count <= 1);
            assert_eq!(engine.observe(sample(3, 10)).outcome, Outcome::EvictedAndAccepted);
            assert_eq!(engine.report().active_series, 1);
        }
    }

    #[test]
    fn attributes_growth_deterministically() {
        let mut engine = Engine::new(Config { max_series: 10, ..Config::default() });
        for id in 0..3 { engine.observe(sample(id, id as u64)); }
        let report = engine.report();
        assert_eq!(report.metrics[0].name, "requests");
        assert_eq!(report.metrics[0].new_series, 3);
        assert_eq!(report.dimensions[0].name, "pod");
    }

    #[test]
    fn top_k_admits_new_metric_by_replacing_deterministic_victim() {
        let mut engine = Engine::new(Config { max_series: 2, overflow: OverflowPolicy::TopK { k: 1 }, ..Config::default() });
        assert_eq!(engine.observe(sample(1, 1)).outcome, Outcome::Accepted);
        let mut other = sample(2, 1);
        other.metric = "other".into();
        assert_eq!(engine.observe(other).outcome, Outcome::Accepted);
        let mut next = sample(3, 1);
        next.metric = "third".into();
        let decision = engine.observe(next);
        assert_eq!(decision.outcome, Outcome::EvictedAndAccepted);
        assert_eq!(decision.reason, "topk_replaced_other_metric");
        assert_eq!(decision.series_count, 2);
    }
}
