//! Deterministic model of HTTP/2 outbound flow control.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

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
    pub actions: Vec<Action>,
}

const fn default_window() -> i64 {
    DEFAULT_WINDOW
}
const fn default_chunk() -> u32 {
    16_384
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
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub elapsed_ticks: u64,
    pub bytes_sent: u64,
    pub utilization: f64,
    pub starvation_detected: bool,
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
}

impl std::fmt::Display for SimError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for SimError {}

#[derive(Clone, Debug)]
struct Stream {
    window: i64,
    max_window: i64,
    remaining: u64,
    bytes_sent: u64,
    blocked_since: Option<u64>,
    blocked_ticks: u64,
    closed: bool,
    starvation: bool,
}

impl Workload {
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
        let mut connection = self.connection_window;
        let mut connection_max = connection;
        let mut connection_capacity =
            u64::try_from(connection).expect("validated nonnegative window");
        let mut streams: BTreeMap<u32, Stream> = BTreeMap::new();
        let mut queue: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
        for (index, action) in self.actions.iter().enumerate() {
            let at = match action {
                Action::AddStream { at, .. }
                | Action::Consume { at, .. }
                | Action::WindowUpdate { at, .. }
                | Action::Close { at, .. } => *at,
            };
            queue.push(Reverse((at, index)));
        }
        let mut events = Vec::new();
        let mut now = 0;
        let mut cursor = 0;
        let mut total_sent = 0u64;
        while let Some(Reverse((at, index))) = queue.pop() {
            now = now.max(at);
            match &self.actions[index] {
                Action::AddStream {
                    stream_id, bytes, ..
                } => {
                    streams.insert(
                        *stream_id,
                        Stream {
                            window: self.stream_window,
                            max_window: self.stream_window,
                            remaining: *bytes,
                            bytes_sent: 0,
                            blocked_since: None,
                            blocked_ticks: 0,
                            closed: false,
                            starvation: false,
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
                    let stream = streams
                        .get(stream_id)
                        .ok_or(SimError::UnknownStream(*stream_id))?;
                    let _ = stream;
                    events.push(event(
                        now,
                        "consume",
                        Some(*stream_id),
                        u64::from(*bytes),
                        connection,
                        streams.get(stream_id).map(|stream| stream.window),
                    ));
                }
                Action::WindowUpdate {
                    stream_id,
                    increment,
                    ..
                } => {
                    let amount = i64::from(*increment);
                    if let Some(id) = stream_id {
                        let stream = streams.get_mut(id).ok_or(SimError::UnknownStream(*id))?;
                        stream.window = stream
                            .window
                            .checked_add(amount)
                            .ok_or(SimError::WindowOverflow)?;
                        if stream.window > MAX_WINDOW {
                            return Err(SimError::WindowOverflow);
                        }
                        stream.max_window = stream.max_window.max(stream.window);
                    } else {
                        connection = connection
                            .checked_add(amount)
                            .ok_or(SimError::WindowOverflow)?;
                        if connection > MAX_WINDOW {
                            return Err(SimError::WindowOverflow);
                        }
                        connection_capacity =
                            connection_capacity.saturating_add(u64::from(*increment));
                        connection_max = connection_max.max(connection);
                    }
                    events.push(event(
                        now,
                        "window_update",
                        *stream_id,
                        u64::from(*increment),
                        connection,
                        stream_id.and_then(|id| streams.get(&id).map(|stream| stream.window)),
                    ));
                }
                Action::Close { stream_id, .. } => {
                    let stream = streams
                        .get_mut(stream_id)
                        .ok_or(SimError::UnknownStream(*stream_id))?;
                    stream.closed = true;
                    if let Some(started) = stream.blocked_since.take() {
                        stream.blocked_ticks += now.saturating_sub(started);
                    }
                    events.push(event(
                        now,
                        "stream_close",
                        Some(*stream_id),
                        0,
                        connection,
                        Some(stream.window),
                    ));
                }
            }
            let mut sent_any = true;
            while sent_any {
                sent_any = false;
                let ids: Vec<u32> = streams.keys().copied().collect();
                if ids.is_empty() {
                    break;
                }
                for offset in 0..ids.len() {
                    let id = ids[(cursor + offset) % ids.len()];
                    let stream = streams.get_mut(&id).expect("stream id was collected");
                    if stream.closed || stream.remaining == 0 {
                        continue;
                    }
                    let available = connection.min(stream.window);
                    if available <= 0 {
                        if stream.blocked_since.is_none() {
                            stream.blocked_since = Some(now);
                            events.push(event(
                                now,
                                "writer_blocked",
                                Some(id),
                                0,
                                connection,
                                Some(stream.window),
                            ));
                        }
                        if now.saturating_sub(stream.blocked_since.unwrap_or(now))
                            >= self.starvation_after
                            && self.starvation_after > 0
                        {
                            stream.starvation = true;
                        }
                        continue;
                    }
                    if let Some(started) = stream.blocked_since.take() {
                        stream.blocked_ticks += now.saturating_sub(started);
                        events.push(event(
                            now,
                            "writer_unblocked",
                            Some(id),
                            0,
                            connection,
                            Some(stream.window),
                        ));
                    }
                    let sent = stream
                        .remaining
                        .min(available as u64)
                        .min(u64::from(self.chunk_size));
                    stream.remaining -= sent;
                    stream.bytes_sent = stream.bytes_sent.saturating_add(sent);
                    total_sent = total_sent.saturating_add(sent);
                    connection -= sent as i64;
                    stream.window -= sent as i64;
                    events.push(event(
                        now,
                        "data",
                        Some(id),
                        sent,
                        connection,
                        Some(stream.window),
                    ));
                    sent_any = true;
                }
                cursor = (cursor + 1) % ids.len();
            }
        }
        for stream in streams.values_mut() {
            if let Some(started) = stream.blocked_since {
                stream.blocked_ticks += now.saturating_sub(started);
            }
            if self.starvation_after > 0
                && stream.remaining > 0
                && stream.blocked_ticks >= self.starvation_after
            {
                stream.starvation = true;
            }
        }
        let stream_metrics: BTreeMap<_, _> = streams
            .into_iter()
            .map(|(id, stream)| {
                (
                    id,
                    StreamMetrics {
                        bytes_sent: stream.bytes_sent,
                        blocked_ticks: stream.blocked_ticks,
                        starvation: stream.starvation,
                        max_stream_window: stream.max_window,
                    },
                )
            })
            .collect();
        let utilization = if connection_capacity == 0 {
            0.0
        } else {
            total_sent as f64 / connection_capacity as f64
        };
        Ok(Report {
            elapsed_ticks: now,
            bytes_sent: total_sent,
            utilization,
            starvation_detected: stream_metrics.values().any(|metric| metric.starvation),
            streams: stream_metrics,
            events,
        })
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
        kind: kind.to_owned(),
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
                    bytes: 8_000,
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
                    bytes: 8_000,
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
    fn competing_streams_are_served_deterministically_and_invariants_hold() {
        let workload = built_in_scenarios().remove("competing").unwrap();
        let first = workload.simulate().unwrap();
        let second = workload.simulate().unwrap();
        assert_eq!(
            serde_json::to_string(&first.events).unwrap(),
            serde_json::to_string(&second.events).unwrap()
        );
        assert_eq!(first.streams[&1].bytes_sent, 16_000);
        assert_eq!(first.streams[&3].bytes_sent, 12_000);
        assert_eq!(first.bytes_sent, 28_000);
        assert!(first.events.iter().all(|event| event.connection_window >= 0
            && event.stream_window.is_none_or(|window| window >= 0)));
    }
    #[test]
    fn detects_a_writer_left_starved_by_window_updates() {
        let report = built_in_scenarios()
            .remove("starvation")
            .unwrap()
            .simulate()
            .unwrap();
        assert!(report.starvation_detected);
        assert!(report.streams.values().any(|stream| stream.starvation));
    }
    #[test]
    fn rejects_window_overflow() {
        let workload = Workload {
            connection_window: MAX_WINDOW,
            stream_window: 1,
            chunk_size: 1,
            starvation_after: 0,
            actions: vec![Action::WindowUpdate {
                stream_id: None,
                increment: 1,
                at: 0,
            }],
        };
        assert_eq!(workload.simulate().unwrap_err(), SimError::WindowOverflow);
    }
}
