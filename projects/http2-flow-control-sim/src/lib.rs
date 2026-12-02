//! Deterministic discrete-time model of HTTP/2 outbound flow control.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_WINDOW: i64 = 65_535;
pub const MAX_WINDOW: i64 = 0x7fff_ffff;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    #[serde(default = "default_window")]
    pub connection_window: i64,
    #[serde(default = "default_window")]
    pub stream_window: i64,
    #[serde(default = "default_chunk")]
    pub chunk_size: u32,
    #[serde(default)]
    pub starvation_after: u64,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub sender_policy: SenderPolicy,
    #[serde(default)]
    pub receiver_policy: ReceiverPolicy,
    #[serde(default)]
    pub scheduler: Scheduler,
    #[serde(default)]
    pub generated: Option<GeneratedWorkload>,
    pub actions: Vec<Action>,
}

/// Parameters for a reproducible workload. Generated actions are appended to
/// explicitly listed actions and use odd client stream IDs starting at 1.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GeneratedWorkload {
    pub stream_count: u32,
    pub min_bytes: u64,
    pub max_bytes: u64,
    #[serde(default)]
    pub max_arrival_tick: u64,
    #[serde(default)]
    pub update_increment: u32,
    #[serde(default)]
    pub stall_count: u32,
    #[serde(default = "default_stall_tick")]
    pub max_stall_tick: u64,
}

const fn default_stall_tick() -> u64 {
    20
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct WorkloadConfig {
    #[serde(default = "default_window")]
    connection_window: i64,
    #[serde(default = "default_window")]
    stream_window: i64,
    #[serde(default = "default_chunk")]
    chunk_size: u32,
    #[serde(default)]
    starvation_after: u64,
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    sender_policy: SenderPolicy,
    #[serde(default)]
    receiver_policy: ReceiverPolicy,
    #[serde(default)]
    scheduler: Scheduler,
    #[serde(default)]
    generated: Option<GeneratedWorkload>,
}

/// Parses the same JSON object shape used by the JSONL CLI header.
pub fn workload_from_config(
    config: &str,
    actions: Vec<Action>,
) -> Result<Workload, serde_json::Error> {
    let config: WorkloadConfig = serde_json::from_str(config)?;
    Ok(Workload {
        connection_window: config.connection_window,
        stream_window: config.stream_window,
        chunk_size: config.chunk_size,
        starvation_after: config.starvation_after,
        seed: config.seed,
        sender_policy: config.sender_policy,
        receiver_policy: config.receiver_policy,
        scheduler: config.scheduler,
        generated: config.generated,
        actions,
    })
}

const fn default_window() -> i64 {
    DEFAULT_WINDOW
}
const fn default_chunk() -> u32 {
    16_384
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SenderPolicy {
    #[default]
    Greedy,
    BoundedBurst,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceiverPolicy {
    #[default]
    Manual,
    Immediate,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scheduler {
    #[default]
    RoundRobin,
    LowestId,
    HighestId,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    AddStream {
        stream_id: u32,
        bytes: u64,
        #[serde(default)]
        at: u64,
    },
    Consume {
        stream_id: u32,
        bytes: u32,
        #[serde(default)]
        at: u64,
    },
    WindowUpdate {
        stream_id: Option<u32>,
        increment: u32,
        #[serde(default)]
        at: u64,
    },
    Close {
        stream_id: u32,
        #[serde(default)]
        at: u64,
    },
}
impl Action {
    fn at(&self) -> u64 {
        match self {
            Self::AddStream { at, .. }
            | Self::Consume { at, .. }
            | Self::WindowUpdate { at, .. }
            | Self::Close { at, .. } => *at,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub at: u64,
    pub kind: String,
    pub stream_id: Option<u32>,
    pub bytes: u64,
    pub connection_window: i64,
    pub stream_window: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct StreamMetrics {
    pub bytes_sent: u64,
    pub blocked_ticks: u64,
    pub starvation: bool,
    pub max_stream_window: i64,
    pub queued_bytes: u64,
    pub fairness_share: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub elapsed_ticks: u64,
    pub bytes_sent: u64,
    pub utilization: f64,
    pub starvation_detected: bool,
    pub total_queued_bytes: u64,
    pub max_queue_bytes: u64,
    pub streams: BTreeMap<u32, StreamMetrics>,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SimError {
    InvalidWindow(i64),
    InvalidStreamId(u32),
    ZeroIncrement,
    WindowOverflow,
    UnknownStream(u32),
    DuplicateStream(u32),
    ClosedStream(u32),
    InvalidConsume {
        stream_id: u32,
        bytes: u32,
        outstanding: u64,
    },
    TimeWentBackwards,
    InvalidGeneratedWorkload,
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SimError {}

#[derive(Clone, Debug)]
struct Stream {
    window: i64,
    max_window: i64,
    remaining: u64,
    sent: u64,
    blocked_since: Option<u64>,
    blocked: u64,
    closed: bool,
    starvation: bool,
    outstanding: u64,
}

impl Workload {
    fn actions(&self) -> Vec<Action> {
        let mut actions = self.actions.clone();
        if let Some(generated) = &self.generated {
            let mut rng = SeededRng(self.seed);
            let streams = generated.stream_count.min(0x3fff_ffff);
            for index in 0..streams {
                let stream_id = index * 2 + 1;
                let at = rng.range(generated.max_arrival_tick);
                let bytes = generated.min_bytes.saturating_add(
                    rng.range(generated.max_bytes.saturating_sub(generated.min_bytes)),
                );
                actions.push(Action::AddStream {
                    stream_id,
                    bytes,
                    at,
                });
                for _ in 0..generated.stall_count {
                    if generated.update_increment > 0 {
                        let update_at = at
                            .saturating_add(1)
                            .saturating_add(rng.range(generated.max_stall_tick));
                        actions.push(Action::WindowUpdate {
                            stream_id: Some(stream_id),
                            increment: generated.update_increment,
                            at: update_at,
                        });
                        actions.push(Action::WindowUpdate {
                            stream_id: None,
                            increment: generated.update_increment,
                            at: update_at,
                        });
                    }
                }
            }
        }
        actions
    }

    pub fn validate(&self) -> Result<(), SimError> {
        if !(0..=MAX_WINDOW).contains(&self.connection_window) {
            return Err(SimError::InvalidWindow(self.connection_window));
        }
        if !(0..=MAX_WINDOW).contains(&self.stream_window) {
            return Err(SimError::InvalidWindow(self.stream_window));
        }
        if self.chunk_size == 0 {
            return Err(SimError::ZeroIncrement);
        }
        if let Some(generated) = &self.generated {
            if generated.min_bytes > generated.max_bytes || generated.stream_count > 0x3fff_ffff {
                return Err(SimError::InvalidGeneratedWorkload);
            }
            if generated.stall_count > 0 && generated.update_increment == 0 {
                return Err(SimError::ZeroIncrement);
            }
        }
        for action in &self.actions {
            match action {
                Action::AddStream { stream_id, .. }
                | Action::Consume { stream_id, .. }
                | Action::Close { stream_id, .. }
                    if *stream_id == 0 || *stream_id > 0x7fff_ffff =>
                {
                    return Err(SimError::InvalidStreamId(*stream_id))
                }
                Action::WindowUpdate {
                    stream_id: Some(id),
                    ..
                } if *id == 0 || *id > 0x7fff_ffff => return Err(SimError::InvalidStreamId(*id)),
                Action::WindowUpdate { increment: 0, .. } => return Err(SimError::ZeroIncrement),
                _ => {}
            }
        }
        Ok(())
    }
    pub fn simulate(&self) -> Result<Report, SimError> {
        self.validate()?;
        let mut actions = self.actions();
        actions.sort_by_key(Action::at);
        let mut streams: BTreeMap<u32, Stream> = BTreeMap::new();
        let mut connection = self.connection_window;
        let mut connection_capacity = self.connection_window as u64;
        let mut total_sent = 0u64;
        let mut max_queue = 0u64;
        let mut now = 0u64;
        let mut cursor = 0usize;
        let mut events = Vec::new();
        for action in &actions {
            if action.at() < now {
                return Err(SimError::TimeWentBackwards);
            }
            now = action.at();
            for stream in streams.values_mut() {
                if stream.remaining > 0 && !stream.closed {
                    if stream.window <= 0 || connection <= 0 {
                        if stream.blocked_since.is_none() {
                            stream.blocked_since = Some(now);
                        }
                    } else if let Some(start) = stream.blocked_since.take() {
                        stream.blocked = stream.blocked.saturating_add(now - start);
                    }
                }
            }
            match action {
                Action::AddStream {
                    stream_id, bytes, ..
                } => {
                    if streams.contains_key(stream_id) {
                        return Err(SimError::DuplicateStream(*stream_id));
                    }
                    streams.insert(
                        *stream_id,
                        Stream {
                            window: self.stream_window,
                            max_window: self.stream_window,
                            remaining: *bytes,
                            sent: 0,
                            blocked_since: None,
                            blocked: 0,
                            closed: false,
                            starvation: false,
                            outstanding: 0,
                        },
                    );
                    events.push(event(
                        now,
                        "stream_open",
                        Some(*stream_id),
                        0,
                        connection,
                        Some(self.stream_window),
                    ));
                }
                Action::Consume {
                    stream_id, bytes, ..
                } => {
                    let s = streams
                        .get_mut(stream_id)
                        .ok_or(SimError::UnknownStream(*stream_id))?;
                    if s.closed {
                        return Err(SimError::ClosedStream(*stream_id));
                    }
                    if u64::from(*bytes) > s.outstanding {
                        return Err(SimError::InvalidConsume {
                            stream_id: *stream_id,
                            bytes: *bytes,
                            outstanding: s.outstanding,
                        });
                    }
                    s.outstanding -= u64::from(*bytes);
                    events.push(event(
                        now,
                        "consume",
                        Some(*stream_id),
                        u64::from(*bytes),
                        connection,
                        Some(s.window),
                    ));
                }
                Action::WindowUpdate {
                    stream_id,
                    increment,
                    ..
                } => {
                    let amount = i64::from(*increment);
                    if let Some(id) = stream_id {
                        let s = streams.get_mut(id).ok_or(SimError::UnknownStream(*id))?;
                        if s.closed {
                            return Err(SimError::ClosedStream(*id));
                        }
                        s.window = s
                            .window
                            .checked_add(amount)
                            .filter(|v| *v <= MAX_WINDOW)
                            .ok_or(SimError::WindowOverflow)?;
                        s.max_window = s.max_window.max(s.window);
                    } else {
                        connection = connection
                            .checked_add(amount)
                            .filter(|v| *v <= MAX_WINDOW)
                            .ok_or(SimError::WindowOverflow)?;
                        connection_capacity =
                            connection_capacity.saturating_add(u64::from(*increment));
                    }
                    events.push(event(
                        now,
                        "window_update",
                        *stream_id,
                        u64::from(*increment),
                        connection,
                        stream_id.and_then(|id| streams.get(&id).map(|s| s.window)),
                    ));
                }
                Action::Close { stream_id, .. } => {
                    let s = streams
                        .get_mut(stream_id)
                        .ok_or(SimError::UnknownStream(*stream_id))?;
                    if s.closed {
                        return Err(SimError::ClosedStream(*stream_id));
                    }
                    s.closed = true;
                    if let Some(start) = s.blocked_since.take() {
                        s.blocked = s.blocked.saturating_add(now - start);
                    }
                    events.push(event(
                        now,
                        "stream_close",
                        Some(*stream_id),
                        0,
                        connection,
                        Some(s.window),
                    ));
                }
            }
            loop {
                let mut ids: Vec<u32> = streams.keys().copied().collect();
                match self.scheduler {
                    Scheduler::RoundRobin => {
                        if !ids.is_empty() {
                            let shift = cursor % ids.len();
                            ids.rotate_left(shift);
                        }
                    }
                    Scheduler::LowestId => {}
                    Scheduler::HighestId => ids.reverse(),
                }
                let mut progressed = false;
                for id in ids {
                    let s = streams.get_mut(&id).expect("known stream");
                    if s.closed || s.remaining == 0 {
                        continue;
                    }
                    let avail = connection.min(s.window);
                    if avail <= 0 {
                        if s.blocked_since.is_none() {
                            s.blocked_since = Some(now);
                            events.push(event(
                                now,
                                "writer_blocked",
                                Some(id),
                                0,
                                connection,
                                Some(s.window),
                            ));
                        }
                        continue;
                    }
                    if let Some(start) = s.blocked_since.take() {
                        s.blocked = s.blocked.saturating_add(now - start);
                        events.push(event(
                            now,
                            "writer_unblocked",
                            Some(id),
                            0,
                            connection,
                            Some(s.window),
                        ));
                    }
                    let n = s
                        .remaining
                        .min(avail as u64)
                        .min(u64::from(self.chunk_size));
                    s.remaining -= n;
                    s.sent += n;
                    s.outstanding += n;
                    total_sent += n;
                    connection -= n as i64;
                    s.window -= n as i64;
                    events.push(event(now, "data", Some(id), n, connection, Some(s.window)));
                    progressed = true;
                    if self.receiver_policy == ReceiverPolicy::Immediate {
                        s.outstanding = 0;
                        events.push(event(
                            now,
                            "consume",
                            Some(id),
                            n,
                            connection,
                            Some(s.window),
                        ));
                    }
                    max_queue = max_queue.max(streams.values().map(|x| x.remaining).sum());
                }
                if !progressed {
                    break;
                }
                if self.sender_policy == SenderPolicy::BoundedBurst {
                    break;
                }
                if self.scheduler == Scheduler::RoundRobin && !streams.is_empty() {
                    cursor = (cursor + 1) % streams.len();
                } else {
                    break;
                }
            }
        }
        let elapsed = now;
        for s in streams.values_mut() {
            if let Some(start) = s.blocked_since {
                s.blocked = s.blocked.saturating_add(elapsed.saturating_sub(start));
            }
            if self.starvation_after > 0 && s.remaining > 0 && s.blocked >= self.starvation_after {
                s.starvation = true;
            }
        }
        let unfinished = streams.values().map(|s| s.remaining).sum::<u64>();
        let metrics: BTreeMap<_, _> = streams
            .into_iter()
            .map(|(id, s)| {
                (
                    id,
                    StreamMetrics {
                        bytes_sent: s.sent,
                        blocked_ticks: s.blocked,
                        starvation: s.starvation,
                        max_stream_window: s.max_window,
                        queued_bytes: s.remaining,
                        fairness_share: if total_sent == 0 {
                            0.0
                        } else {
                            s.sent as f64 / total_sent as f64
                        },
                    },
                )
            })
            .collect();
        Ok(Report {
            elapsed_ticks: elapsed,
            bytes_sent: total_sent,
            utilization: if connection_capacity == 0 {
                0.0
            } else {
                total_sent as f64 / connection_capacity as f64
            },
            starvation_detected: metrics.values().any(|m| m.starvation),
            total_queued_bytes: unfinished,
            max_queue_bytes: max_queue,
            streams: metrics,
            events,
        })
    }
}

/// Small fixed algorithm so seeded traces remain stable across Rust versions.
struct SeededRng(u64);
impl SeededRng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
    fn range(&mut self, maximum: u64) -> u64 {
        if maximum == u64::MAX {
            self.next()
        } else {
            self.next() % (maximum + 1)
        }
    }
}
fn event(
    at: u64,
    kind: &str,
    stream_id: Option<u32>,
    bytes: u64,
    connection_window: i64,
    stream_window: Option<i64>,
) -> Event {
    Event {
        at,
        kind: kind.into(),
        stream_id,
        bytes,
        connection_window,
        stream_window,
    }
}

pub fn built_in_scenarios() -> BTreeMap<&'static str, Workload> {
    let mut out = BTreeMap::new();
    out.insert(
        "competing",
        Workload {
            connection_window: 12_000,
            stream_window: 8_000,
            chunk_size: 2_000,
            starvation_after: 20,
            seed: 17,
            sender_policy: SenderPolicy::Greedy,
            receiver_policy: ReceiverPolicy::Manual,
            scheduler: Scheduler::RoundRobin,
            generated: None,
            actions: vec![
                Action::AddStream {
                    stream_id: 1,
                    bytes: 20_000,
                    at: 0,
                },
                Action::AddStream {
                    stream_id: 3,
                    bytes: 20_000,
                    at: 0,
                },
                Action::Consume {
                    stream_id: 1,
                    bytes: 6_000,
                    at: 4,
                },
                Action::WindowUpdate {
                    stream_id: Some(1),
                    increment: 8_000,
                    at: 4,
                },
                Action::WindowUpdate {
                    stream_id: None,
                    increment: 8_000,
                    at: 4,
                },
                Action::Consume {
                    stream_id: 3,
                    bytes: 6_000,
                    at: 8,
                },
                Action::WindowUpdate {
                    stream_id: Some(3),
                    increment: 8_000,
                    at: 8,
                },
                Action::WindowUpdate {
                    stream_id: None,
                    increment: 8_000,
                    at: 8,
                },
            ],
        },
    );
    out.insert(
        "starvation",
        Workload {
            connection_window: 4_000,
            stream_window: 4_000,
            chunk_size: 4_000,
            starvation_after: 5,
            seed: 0,
            sender_policy: SenderPolicy::Greedy,
            receiver_policy: ReceiverPolicy::Manual,
            scheduler: Scheduler::RoundRobin,
            generated: None,
            actions: vec![
                Action::AddStream {
                    stream_id: 1,
                    bytes: 8_000,
                    at: 0,
                },
                Action::AddStream {
                    stream_id: 3,
                    bytes: 8_000,
                    at: 0,
                },
                Action::WindowUpdate {
                    stream_id: Some(1),
                    increment: 4_000,
                    at: 10,
                },
                Action::WindowUpdate {
                    stream_id: None,
                    increment: 4_000,
                    at: 20,
                },
            ],
        },
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_competing_accounting() {
        let r = built_in_scenarios()["competing"].simulate().unwrap();
        assert_eq!(
            r.bytes_sent,
            r.streams.values().map(|s| s.bytes_sent).sum::<u64>()
        );
        assert_eq!(r.total_queued_bytes, 12_000);
        assert_eq!(
            serde_json::to_vec(&r).unwrap(),
            serde_json::to_vec(&built_in_scenarios()["competing"].simulate().unwrap()).unwrap()
        );
    }
    #[test]
    fn invalid_updates_and_consumption_rejected() {
        let w = Workload {
            connection_window: MAX_WINDOW,
            stream_window: 1,
            chunk_size: 1,
            starvation_after: 0,
            seed: 0,
            sender_policy: SenderPolicy::default(),
            receiver_policy: ReceiverPolicy::default(),
            scheduler: Scheduler::default(),
            generated: None,
            actions: vec![Action::WindowUpdate {
                stream_id: None,
                increment: 1,
                at: 0,
            }],
        };
        assert_eq!(w.simulate().unwrap_err(), SimError::WindowOverflow);
    }

    #[test]
    fn generated_traces_repeat_by_seed_and_vary_across_seeds() {
        let config = r#"{"connection_window":10,"stream_window":10,"chunk_size":10,"seed":41,"generated":{"stream_count":3,"min_bytes":30,"max_bytes":50,"max_arrival_tick":4,"stall_count":2,"max_stall_tick":8,"update_increment":10}}"#;
        let workload = workload_from_config(config, vec![]).unwrap();
        let first = workload.simulate().unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&workload.simulate().unwrap()).unwrap()
        );
        let other = workload_from_config(&config.replace("41", "42"), vec![])
            .unwrap()
            .simulate()
            .unwrap();
        assert_ne!(
            serde_json::to_vec(&first.events).unwrap(),
            serde_json::to_vec(&other.events).unwrap()
        );
        assert!(first
            .events
            .iter()
            .any(|event| event.kind == "writer_blocked"));
    }
}
