use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub partition: String,
    pub timestamp: i64,
    pub sequence: u64,
    #[serde(default)]
    pub payload: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Input {
    Event { partition: String, timestamp: i64, #[serde(default)] sequence: Option<u64>, #[serde(default)] payload: serde_json::Value },
    Idle { partition: String },
    Rejoin { partition: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Output {
    Event { event: Event },
    Watermark { watermark: Option<i64>, partition: String, state: String },
    Late { event: Event, disposition: String },
    Summary { late_events: u64, emitted_events: u64, watermark: Option<i64> },
}

#[derive(Clone, Debug)]
pub struct Config { pub lateness: i64, pub max_buffer: usize }
impl Default for Config { fn default() -> Self { Self { lateness: 0, max_buffer: 100_000 } } }

#[derive(Clone, Debug, Default)]
struct Partition { max_seen: Option<i64>, watermark: Option<i64>, idle: bool }

pub struct Engine {
    config: Config,
    partitions: HashMap<String, Partition>,
    buffer: BTreeMap<(i64, String, u64), Event>,
    global: Option<i64>,
    late: u64,
    emitted: u64,
    sequence: u64,
}
impl Engine {
    pub fn new(config: Config) -> Self { Self { config, partitions: HashMap::new(), buffer: BTreeMap::new(), global: None, late: 0, emitted: 0, sequence: 0 } }
    pub fn process(&mut self, input: Input) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::Event { partition, timestamp, sequence, payload } => {
                let p = self.partitions.entry(partition.clone()).or_default();
                if p.idle { p.idle = false; out.push(Output::Watermark { watermark: self.global, partition: partition.clone(), state: "rejoin".into() }); }
                let seq = sequence.unwrap_or_else(|| { let n = self.sequence; self.sequence = self.sequence.saturating_add(1); n });
                let event = Event { partition: partition.clone(), timestamp, sequence: seq, payload };
                if self.global.is_some_and(|w| timestamp <= w) || p.watermark.is_some_and(|w| timestamp <= w) {
                    self.late += 1; out.push(Output::Late { event, disposition: "behind_watermark".into() }); return out;
                }
                p.max_seen = Some(p.max_seen.map_or(timestamp, |m| m.max(timestamp)));
                p.watermark = Some(p.max_seen.unwrap().saturating_sub(self.config.lateness));
                if self.buffer.len() >= self.config.max_buffer.max(1) {
                    self.late += 1; out.push(Output::Late { event, disposition: "buffer_full".into() }); return out;
                }
                self.buffer.insert((timestamp, partition, seq), event);
            }
            Input::Idle { partition } => {
                self.partitions.entry(partition.clone()).or_default().idle = true;
                out.push(Output::Watermark { watermark: self.global, partition, state: "idle".into() });
            }
            Input::Rejoin { partition } => {
                self.partitions.entry(partition.clone()).or_default().idle = false;
                out.push(Output::Watermark { watermark: self.global, partition, state: "rejoin".into() });
            }
        }
        let active: Vec<i64> = self.partitions.values().filter(|p| !p.idle).filter_map(|p| p.watermark).collect();
        if !active.is_empty() {
            let next = *active.iter().min().unwrap();
            if self.global.is_none_or(|w| next > w) { self.global = Some(next); }
        }
        let watermark = self.global;
        let ready: Vec<_> = self.buffer.keys().take_while(|(t, _, _)| watermark.is_some_and(|w| *t <= w)).cloned().collect();
        for key in ready { if let Some(event) = self.buffer.remove(&key) { self.emitted += 1; out.push(Output::Event { event }); } }
        out
    }
    pub fn finish(&mut self) -> Vec<Output> {
        let mut out = Vec::new();
        for (_, event) in std::mem::take(&mut self.buffer) { self.emitted += 1; out.push(Output::Event { event }); }
        out.push(Output::Summary { late_events: self.late, emitted_events: self.emitted, watermark: self.global }); out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ev(partition: &str, timestamp: i64, sequence: u64) -> Input { Input::Event { partition: partition.into(), timestamp, sequence: Some(sequence), payload: serde_json::Value::Null } }
    #[test]
    fn bounded_lateness_idle_rejoin_and_stable_ties() {
        let mut e = Engine::new(Config { lateness: 2, max_buffer: 8 });
        assert!(e.process(ev("a", 10, 0)).is_empty());
        assert!(e.process(ev("b", 8, 1)).is_empty());
        let out = e.process(Input::Idle { partition: "b".into() });
        assert!(out.iter().any(|o| matches!(o, Output::Event { event } if event.timestamp == 8)));
        let out = e.process(ev("a", 12, 2));
        assert!(out.iter().any(|o| matches!(o, Output::Event { event } if event.timestamp == 10)));
        let out = e.process(ev("a", 9, 3));
        assert!(out.iter().any(|o| matches!(o, Output::Late { .. })));
        e.process(Input::Rejoin { partition: "b".into() });
        assert_eq!(e.finish().iter().filter(|o| matches!(o, Output::Summary { late_events: 1, .. })).count(), 1);
    }
}
