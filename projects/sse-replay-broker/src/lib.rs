//! Ordered, resumable SSE delivery with explicit stale-cursor and slow-consumer behavior.
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: u64,
    pub name: Option<String>,
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    Stale { requested: u64, earliest: u64 },
    Future { requested: u64, latest: u64 },
}
impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale {
                requested,
                earliest,
            } => write!(
                f,
                "stale cursor {requested}; earliest retained event is {earliest}"
            ),
            Self::Future { requested, latest } => {
                write!(f, "future cursor {requested}; latest event is {latest}")
            }
        }
    }
}
impl std::error::Error for ReplayError {}

/// Append-only sequence log contract. IDs are assigned by append and replay is exclusive of `after`.
pub trait EventLog {
    fn append(&mut self, name: Option<&str>, data: &str) -> io::Result<Event>;
    fn replay_after(&self, after: u64) -> Result<Vec<Event>, ReplayError>;
    fn bounds(&self) -> (u64, u64); // (earliest retained ID, latest ID); (0, 0) means empty.
    fn retention_floor(&self) -> u64 {
        self.bounds().0
    }
}

#[derive(Default)]
pub struct MemoryLog {
    events: Vec<Event>,
    retention_floor: u64,
}
impl MemoryLog {
    /// Discard a prefix while preserving the next append ID and make older cursors explicitly stale.
    pub fn retain_from(&mut self, first_id: u64) {
        self.events.retain(|event| event.id >= first_id);
        self.retention_floor = self.retention_floor.max(first_id);
    }
}
impl EventLog for MemoryLog {
    fn append(&mut self, name: Option<&str>, data: &str) -> io::Result<Event> {
        let id = self.events.last().map_or(self.retention_floor.max(1), |e| {
            e.id.checked_add(1).expect("sequence ID exhausted")
        });
        let event = Event {
            id,
            name: name.map(str::to_owned),
            data: data.to_owned(),
        };
        self.events.push(event.clone());
        Ok(event)
    }
    fn replay_after(&self, after: u64) -> Result<Vec<Event>, ReplayError> {
        let (earliest, latest) = self.bounds();
        if latest != 0 && after < self.retention_floor().saturating_sub(1) {
            return Err(ReplayError::Stale {
                requested: after,
                earliest,
            });
        }
        if after > latest {
            return Err(ReplayError::Future {
                requested: after,
                latest,
            });
        }
        Ok(self
            .events
            .iter()
            .filter(|e| e.id > after)
            .cloned()
            .collect())
    }
    fn bounds(&self) -> (u64, u64) {
        (
            self.events.first().map_or(0, |e| e.id),
            self.events.last().map_or(0, |e| e.id),
        )
    }
    fn retention_floor(&self) -> u64 {
        self.retention_floor.max(self.bounds().0)
    }
}

/// Length-prefixed-by-text durable journal. Each record is `id<TAB>name<TAB>hex(data)\n`; hex
/// encoding makes arbitrary UTF-8/newlines unambiguous. A torn final line is rejected on open.
pub struct FileLog {
    file: File,
    memory: MemoryLog,
    next_id: u64,
}
impl FileLog {
    /// Mark earlier cursors stale without rewriting the append-only journal.
    pub fn retain_from(&mut self, first_id: u64) {
        self.memory.retain_from(first_id);
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let read = OpenOptions::new().read(true).open(path);
        let mut memory = MemoryLog::default();
        if let Ok(file) = read {
            for (line_no, line) in BufReader::new(file).lines().enumerate() {
                let line = line?;
                let mut parts = line.splitn(3, '\t');
                let id: u64 = parts
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| invalid(line_no, "invalid sequence"))?;
                let name = parts
                    .next()
                    .ok_or_else(|| invalid(line_no, "missing event name"))?;
                let data = parts
                    .next()
                    .ok_or_else(|| invalid(line_no, "missing payload"))?;
                let bytes =
                    decode_hex(data).ok_or_else(|| invalid(line_no, "invalid payload encoding"))?;
                let data = String::from_utf8(bytes)
                    .map_err(|_| invalid(line_no, "payload is not UTF-8"))?;
                let expected = memory.events.last().map_or(1, |e| e.id + 1);
                if id != expected {
                    return Err(invalid(line_no, "non-contiguous sequence"));
                }
                memory.events.push(Event {
                    id,
                    name: if name == "-" {
                        None
                    } else {
                        Some(name.to_owned())
                    },
                    data,
                });
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)?;
        let next_id = memory
            .events
            .last()
            .map_or(1, |e| e.id.checked_add(1).expect("sequence ID exhausted"));
        Ok(Self {
            file,
            memory,
            next_id,
        })
    }
}
fn invalid(line: usize, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("journal line {}: {why}", line + 1),
    )
}
fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}
impl EventLog for FileLog {
    fn append(&mut self, name: Option<&str>, data: &str) -> io::Result<Event> {
        if name.is_some_and(|n| n.contains(['\t', '\n', '\r'])) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "event name contains a delimiter",
            ));
        }
        let id = self.next_id;
        write!(self.file, "{}\t{}\t", id, name.unwrap_or("-"))?;
        for byte in data.as_bytes() {
            write!(self.file, "{byte:02x}")?;
        }
        self.file.write_all(b"\n")?;
        self.file.sync_data()?;
        let event = Event {
            id,
            name: name.map(str::to_owned),
            data: data.to_owned(),
        };
        self.memory.events.push(event.clone());
        self.next_id = id.checked_add(1).expect("sequence ID exhausted");
        Ok(event)
    }
    fn replay_after(&self, after: u64) -> Result<Vec<Event>, ReplayError> {
        self.memory.replay_after(after)
    }
    fn bounds(&self) -> (u64, u64) {
        self.memory.bounds()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlowPolicy {
    Disconnect,
    Resynchronize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubscriberState {
    Active,
    Disconnected { lagged_at: u64 },
    ResyncRequired { after: u64, through: u64 },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishResult {
    pub queued: usize,
    pub lagged: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct Subscriber {
    capacity: usize,
    queue: VecDeque<Event>,
    pub state: SubscriberState,
    pub last_delivered: u64,
}
#[derive(Default)]
pub struct Broker<L: EventLog> {
    pub log: L,
    subscribers: BTreeMap<String, Subscriber>,
    policy: Option<SlowPolicy>,
}
impl<L: EventLog> Broker<L> {
    pub fn new(log: L, policy: SlowPolicy) -> Self {
        Self {
            log,
            subscribers: BTreeMap::new(),
            policy: Some(policy),
        }
    }
    pub fn subscribe(
        &mut self,
        key: impl Into<String>,
        after: u64,
        capacity: usize,
    ) -> Result<usize, ReplayError> {
        let key = key.into();
        let replay = self.log.replay_after(after)?;
        let mut sub = Subscriber {
            capacity: capacity.max(1),
            queue: VecDeque::new(),
            state: SubscriberState::Active,
            last_delivered: after,
        };
        for event in replay {
            if sub.queue.len() == sub.capacity {
                sub.queue.clear();
                sub.state = SubscriberState::ResyncRequired {
                    after,
                    through: self.log.bounds().1,
                };
                break;
            }
            sub.queue.push_back(event);
        }
        let count = sub.queue.len();
        self.subscribers.insert(key, sub);
        Ok(count)
    }
    pub fn publish(&mut self, name: Option<&str>, data: &str) -> io::Result<PublishResult> {
        let event = self.log.append(name, data)?;
        let mut lagged = Vec::new();
        let policy = self.policy.unwrap_or(SlowPolicy::Disconnect);
        for (key, sub) in &mut self.subscribers {
            if !matches!(sub.state, SubscriberState::Active) {
                continue;
            }
            if sub.queue.len() == sub.capacity {
                lagged.push(key.clone());
                sub.state = match policy {
                    SlowPolicy::Disconnect => SubscriberState::Disconnected {
                        lagged_at: event.id,
                    },
                    SlowPolicy::Resynchronize => SubscriberState::ResyncRequired {
                        after: sub.last_delivered,
                        through: event.id,
                    },
                };
                if policy == SlowPolicy::Resynchronize {
                    sub.queue.clear();
                }
            } else {
                sub.queue.push_back(event.clone());
            }
        }
        let queued = self
            .subscribers
            .values()
            .filter(|s| matches!(s.state, SubscriberState::Active))
            .map(|s| s.queue.len())
            .sum();
        Ok(PublishResult { queued, lagged })
    }
    pub fn pop(&mut self, key: &str) -> Option<Event> {
        let sub = self.subscribers.get_mut(key)?;
        if !matches!(sub.state, SubscriberState::Active) {
            return None;
        }
        let event = sub.queue.pop_front()?;
        sub.last_delivered = event.id;
        Some(event)
    }
    pub fn subscriber(&self, key: &str) -> Option<&Subscriber> {
        self.subscribers.get(key)
    }
}

/// Encode one SSE record. Payload newlines become separate `data:` fields per the SSE grammar.
pub fn encode_event(event: &Event) -> String {
    let mut out = String::new();
    if let Some(name) = &event.name {
        out.push_str("event: ");
        out.push_str(name);
        out.push('\n');
    }
    out.push_str("id: ");
    out.push_str(&event.id.to_string());
    out.push('\n');
    for line in event.data.split('\n') {
        out.push_str("data: ");
        out.push_str(line.strip_suffix('\r').unwrap_or(line));
        out.push('\n');
    }
    out.push('\n');
    out
}
pub fn encode_comment(comment: &str) -> String {
    let mut out = String::new();
    for line in comment.split('\n') {
        out.push_str(": ");
        out.push_str(line.strip_suffix('\r').unwrap_or(line));
        out.push('\n');
    }
    out.push('\n');
    out
}
pub fn heartbeat() -> &'static str {
    ": heartbeat\n\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_is_ordered_and_rejects_stale_and_future_cursors() {
        let mut log = MemoryLog::default();
        for value in ["a", "b", "c"] {
            log.append(None, value).unwrap();
        }
        assert_eq!(
            log.replay_after(1)
                .unwrap()
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(
            log.replay_after(4),
            Err(ReplayError::Future {
                requested: 4,
                latest: 3
            })
        );
    }
    #[test]
    fn slow_subscriber_is_observably_disconnected_without_growth() {
        let mut broker = Broker::new(MemoryLog::default(), SlowPolicy::Disconnect);
        broker.subscribe("slow", 0, 1).unwrap();
        broker.publish(None, "one").unwrap();
        let result = broker.publish(None, "two").unwrap();
        let sub = broker.subscriber("slow").unwrap();
        assert_eq!(result.lagged, vec!["slow"]);
        assert_eq!(sub.state, SubscriberState::Disconnected { lagged_at: 2 });
        assert_eq!(sub.queue.len(), 1);
    }
    #[test]
    fn resync_policy_clears_ambiguous_queue_and_requires_replay() {
        let mut broker = Broker::new(MemoryLog::default(), SlowPolicy::Resynchronize);
        broker.subscribe("s", 0, 1).unwrap();
        broker.publish(None, "a").unwrap();
        broker.publish(None, "b").unwrap();
        let sub = broker.subscriber("s").unwrap();
        assert!(sub.queue.is_empty());
        assert_eq!(
            sub.state,
            SubscriberState::ResyncRequired {
                after: 0,
                through: 2
            }
        );
    }
    #[test]
    fn framing_preserves_multiline_payload_boundaries() {
        let event = Event {
            id: 9,
            name: Some("update".into()),
            data: "first\nsecond\n".into(),
        };
        assert_eq!(
            encode_event(&event),
            "event: update\nid: 9\ndata: first\ndata: second\ndata: \n\n"
        );
        assert_eq!(encode_comment("a\nb"), ": a\n: b\n\n");
        assert_eq!(heartbeat(), ": heartbeat\n\n");
    }
}
