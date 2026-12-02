use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NodeId(String);

impl NodeId {
    pub fn new(value: impl Into<String>) -> Result<Self, ClockError> {
        let value = value.into();
        if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
            return Err(ClockError::InvalidNodeId(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Timestamp {
    pub physical: u64,
    pub logical: u64,
    pub node: NodeId,
}

impl Ord for Timestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.physical, self.logical, &self.node.0).cmp(&(other.physical, other.logical, &other.node.0))
    }
}
impl PartialOrd for Timestamp { fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) } }

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClockError { InvalidNodeId(String), LogicalCounterExhausted, PhysicalTimeExhausted }
impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::InvalidNodeId(s) => write!(f, "invalid node identity: {s:?}"), Self::LogicalCounterExhausted => write!(f, "logical counter exhausted"), Self::PhysicalTimeExhausted => write!(f, "physical time exhausted") }
    }
}
impl std::error::Error for ClockError {}

#[derive(Clone, Debug)]
pub struct HybridClock { node: NodeId, last: Timestamp, max_logical: u64 }

impl HybridClock {
    pub fn new(node: NodeId) -> Self { Self::with_max_logical(node, u64::MAX) }
    pub fn with_max_logical(node: NodeId, max_logical: u64) -> Self {
        let last = Timestamp { physical: 0, logical: 0, node: node.clone() };
        Self { node, last, max_logical }
    }
    pub fn last(&self) -> &Timestamp { &self.last }

    pub fn tick(&mut self, physical_now: u64) -> Result<Timestamp, ClockError> {
        let (physical, logical) = if physical_now > self.last.physical { (physical_now, 0) }
        else { (self.last.physical, self.next_logical(self.last.logical)?) };
        self.last = Timestamp { physical, logical, node: self.node.clone() };
        Ok(self.last.clone())
    }

    pub fn receive(&mut self, remote: &Timestamp, physical_now: u64) -> Result<Timestamp, ClockError> {
        let max_physical = self.last.physical.max(remote.physical).max(physical_now);
        let logical = if max_physical == self.last.physical && max_physical == remote.physical {
            self.next_logical(self.last.logical.max(remote.logical))?
        } else if max_physical == self.last.physical { self.next_logical(self.last.logical)? }
        else if max_physical == remote.physical { self.next_logical(remote.logical)? }
        else { 0 };
        self.last = Timestamp { physical: max_physical, logical, node: self.node.clone() };
        Ok(self.last.clone())
    }

    fn next_logical(&self, value: u64) -> Result<u64, ClockError> {
        value.checked_add(1).filter(|n| *n <= self.max_logical).ok_or(ClockError::LogicalCounterExhausted)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event<T> { pub stream: String, pub sequence: u64, pub timestamp: Timestamp, pub value: T }

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeResult<T> { pub events: Vec<Event<T>>, pub ambiguous_pairs: usize }

/// Deterministic K-way merge. Per-stream order is mandatory; among currently
/// eligible heads, the HLC and then stream/sequence define a stable choice.
pub fn merge_streams<T: Clone>(streams: &[Vec<Event<T>>]) -> Result<MergeResult<T>, String> {
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    for stream in streams {
        let mut prev: Option<&Event<T>> = None;
        for event in stream {
            if !seen.insert(event.stream.clone()) && prev.is_none() { return Err("stream identifier occurs in multiple input streams".into()); }
            if let Some(p) = prev {
                if event.stream != p.stream || event.sequence != p.sequence.checked_add(1).ok_or("sequence overflow")? {
                    return Err("input stream sequence is not contiguous".into());
                }
            }
            prev = Some(event);
        }
    }
    let mut positions = vec![0usize; streams.len()];
    let mut events = Vec::new();
    let mut ambiguous_pairs = 0usize;
    while events.len() < streams.iter().map(Vec::len).sum() {
        let mut available: Vec<(usize, &Event<T>)> = streams.iter().enumerate().filter_map(|(i,s)| s.get(positions[i]).map(|e|(i,e))).collect();
        if available.is_empty() { break; }
        for a in 0..available.len() { for b in (a+1)..available.len() {
            if available[a].1.timestamp.physical == available[b].1.timestamp.physical
                && available[a].1.timestamp.logical == available[b].1.timestamp.logical { ambiguous_pairs += 1; }
        }}
        available.sort_by(|a,b| a.1.timestamp.cmp(&b.1.timestamp).then_with(|| a.1.stream.cmp(&b.1.stream)).then_with(|| a.1.sequence.cmp(&b.1.sequence)));
        let (stream_idx, event) = available[0];
        events.push(event.clone());
        positions[stream_idx] += 1;
    }
    Ok(MergeResult { events, ambiguous_pairs })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ReplayRecord {
    Tick { now: u64 },
    Receive { now: u64, remote: Timestamp },
    Event { stream: String, sequence: u64, value: serde_json::Value },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayLine { pub version: u32, pub record: ReplayRecord }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayOutput { pub clocks: Vec<Timestamp>, pub streams: Vec<Vec<Event<serde_json::Value>>> }

pub fn replay(node: NodeId, input: &str) -> Result<ReplayOutput, String> {
    let mut clock = HybridClock::new(node);
    let mut clocks = Vec::new();
    let mut streams: Vec<Vec<Event<serde_json::Value>>> = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        let parsed: ReplayLine = serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_no+1))?;
        if parsed.version != 1 { return Err(format!("line {}: unsupported replay version {}", line_no+1, parsed.version)); }
        match parsed.record {
            ReplayRecord::Tick { now } => clocks.push(clock.tick(now).map_err(|e| format!("line {}: {e}", line_no+1))?),
            ReplayRecord::Receive { now, remote } => clocks.push(clock.receive(&remote, now).map_err(|e| format!("line {}: {e}", line_no+1))?),
            ReplayRecord::Event { stream, sequence, value } => {
                let idx = streams.iter().position(|s| s.first().is_some_and(|e| e.stream == stream)).unwrap_or_else(|| { streams.push(Vec::new()); streams.len()-1 });
                if let Some(last) = streams[idx].last() {
                    if sequence != last.sequence.checked_add(1).ok_or_else(|| format!("line {}: sequence overflow", line_no+1))? { return Err(format!("line {}: non-contiguous sequence for stream {stream}", line_no+1)); }
                }
                streams[idx].push(Event { stream, sequence, timestamp: clock.last().clone(), value });
            }
        }
    }
    Ok(ReplayOutput { clocks, streams })
}
