use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event { pub partition: String, pub timestamp: i64, pub sequence: u64, #[serde(default)] pub payload: serde_json::Value }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag="op", rename_all="snake_case")]
pub enum Input {
    Event { partition: String, timestamp: i64, #[serde(default)] sequence: Option<u64>, #[serde(default)] payload: serde_json::Value },
    Idle { partition: String }, Rejoin { partition: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag="type", rename_all="snake_case")]
pub enum Output { Event { event: Event }, Watermark { watermark: Option<i64>, partition: String, state: String }, Late { event: Event, disposition: String }, Summary { late_events: u64, emitted_events: u64, watermark: Option<i64> } }

#[derive(Clone, Debug)]
pub struct Config { pub lateness: i64, pub max_buffer: usize }
impl Default for Config { fn default() -> Self { Self { lateness: 0, max_buffer: 100_000 } } }
#[derive(Clone, Debug, Default)]
struct Partition { max_seen: Option<i64>, watermark: Option<i64>, idle: bool }

pub struct Engine { config: Config, partitions: HashMap<String, Partition>, buffer: BTreeMap<(i64,String,u64,u64),Event>, global: Option<i64>, late: u64, emitted: u64, sequence: u64, ordinal: u64 }
impl Engine {
    pub fn new(config: Config) -> Self { Self { config: Config { lateness: config.lateness.max(0), max_buffer: config.max_buffer.max(1) }, partitions: HashMap::new(), buffer: BTreeMap::new(), global: None, late: 0, emitted: 0, sequence: 0, ordinal: 0 } }
    fn advance(&mut self) -> Vec<Output> {
        let active: Vec<_> = self.partitions.values().filter(|p| !p.idle).collect();
        let candidate = if active.iter().any(|p| p.watermark.is_none()) { None } else { active.iter().filter_map(|p| p.watermark).min() };
        if let Some(next) = candidate { self.global = Some(self.global.map_or(next, |old| old.max(next))); }
        let ready: Vec<_> = self.buffer.keys().take_while(|(t,_,_,_)| self.global.is_some_and(|w| *t <= w)).cloned().collect();
        ready.into_iter().filter_map(|key| self.buffer.remove(&key)).map(|event| { self.emitted += 1; Output::Event { event } }).collect()
    }
    pub fn process(&mut self, input: Input) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::Event { partition, timestamp, sequence, payload } => {
                let was_idle = self.partitions.get(&partition).is_some_and(|p| p.idle);
                if was_idle { self.partitions.get_mut(&partition).unwrap().idle = false; out.push(Output::Watermark { watermark: self.global, partition: partition.clone(), state: "rejoin".into() }); }
                let seq = sequence.unwrap_or_else(|| { let n=self.sequence; self.sequence=self.sequence.saturating_add(1); n });
                let event=Event { partition: partition.clone(), timestamp, sequence: seq, payload };
                let p=self.partitions.entry(partition.clone()).or_default();
                if self.global.is_some_and(|w| timestamp <= w) || p.watermark.is_some_and(|w| timestamp <= w) { self.late+=1; out.push(Output::Late { event, disposition:"behind_watermark".into() }); return out; }
                if self.buffer.len() >= self.config.max_buffer { self.late+=1; out.push(Output::Late { event, disposition:"buffer_full".into() }); return out; }
                p.max_seen=Some(p.max_seen.map_or(timestamp,|m|m.max(timestamp)));
                p.watermark=Some(p.max_seen.unwrap().saturating_sub(self.config.lateness));
                let ord=self.ordinal; self.ordinal=self.ordinal.saturating_add(1);
                self.buffer.insert((timestamp,partition,seq,ord),event);
            }
            Input::Idle { partition } => { self.partitions.entry(partition.clone()).or_default().idle=true; out.push(Output::Watermark { watermark:self.global, partition, state:"idle".into() }); }
            Input::Rejoin { partition } => {
                let p = self.partitions.entry(partition.clone()).or_default();
                p.idle = false;
                p.max_seen = None;
                p.watermark = None;
                out.push(Output::Watermark { watermark:self.global, partition, state:"rejoin".into() });
            }
        }
        out.extend(self.advance()); out
    }
    pub fn finish(&mut self) -> Vec<Output> {
        let mut out: Vec<_> = std::mem::take(&mut self.buffer).into_values().map(|event| { self.emitted+=1; Output::Event { event } }).collect();
        out.push(Output::Summary { late_events:self.late, emitted_events:self.emitted, watermark:self.global }); out
    }
}

#[cfg(test)]
mod tests {
 use super::*;
 fn event(p:&str,t:i64,s:u64)->Input { Input::Event { partition:p.into(),timestamp:t,sequence:Some(s),payload:serde_json::Value::Null } }
 #[test]
 fn idle_rejoin_lateness_and_deterministic_ties() {
  let mut e=Engine::new(Config { lateness:2,max_buffer:8 });
  assert!(e.process(event("a",10,0)).is_empty());
  assert!(e.process(event("b",8,1)).iter().any(|x|matches!(x,Output::Late{disposition,..} if disposition=="behind_watermark")));
  e.process(Input::Idle { partition:"b".into() });
  assert!(e.process(event("a",12,2)).iter().any(|x|matches!(x,Output::Event{event} if event.timestamp==10)));
  assert!(e.process(event("a",9,3)).iter().any(|x|matches!(x,Output::Late{disposition,..} if disposition=="behind_watermark")));
  e.process(Input::Rejoin { partition:"b".into() }); let tail=e.finish(); assert!(tail.iter().any(|x|matches!(x,Output::Summary{late_events:2,..})));
  let mut ties=Engine::new(Config::default());
  assert!(ties.process(event("p",1,4)).iter().any(|o|matches!(o,Output::Event{..})));
  assert!(ties.process(event("p",1,4)).iter().any(|o|matches!(o,Output::Late{..})));
 }
 #[test]
 fn rejoined_partition_waits_for_fresh_event_time_progress() {
  let mut e=Engine::new(Config { lateness:2, max_buffer:8 });
  e.process(event("a",10,0));
  e.process(Input::Idle { partition:"b".into() });
  e.process(event("a",12,1));
  let resumed=e.process(Input::Rejoin { partition:"b".into() });
  assert!(!resumed.iter().any(|o|matches!(o,Output::Event{..})));
  e.process(event("a",14,2));
  let advanced=e.process(event("b",15,3));
  assert!(advanced.iter().any(|o|matches!(o,Output::Event{event} if event.timestamp==12)));
 }
 #[test]
 fn bounded_buffer_counts_dropped_input() { let mut e=Engine::new(Config { lateness:100,max_buffer:1 }); e.process(event("a",10,0)); assert!(e.process(event("b",11,1)).iter().any(|o|matches!(o,Output::Late{disposition,..} if disposition=="buffer_full"))); }
}
