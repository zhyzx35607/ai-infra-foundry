//! Bounded deterministic HTTP/2 outbound flow-control simulator.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod rng;

pub const DEFAULT_WINDOW: i64 = 65_535;
pub const MAX_WINDOW: i64 = 0x7fff_ffff;
pub const MAX_FRAME_SIZE: u32 = 0x00ff_ffff;
pub const MAX_STREAMS: usize = 1_024;
pub const MAX_ACTIONS: usize = 50_000;
pub const MAX_EVENTS: usize = 250_000;
pub const MAX_TICKS: u64 = 1_000_000_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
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
    pub horizon_ticks: Option<u64>,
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
    #[serde(default)]
    pub actions: Vec<Action>,
}

/// Parameters for seeded stream arrivals and non-overlapping receiver stalls.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedWorkload {
    pub stream_count: u32,
    pub min_bytes: u64,
    pub max_bytes: u64,
    #[serde(default)]
    pub max_arrival_tick: u64,
    #[serde(default)]
    pub stall_count: u32,
    #[serde(default = "default_stall_tick")]
    pub max_stall_tick: u64,
}

const fn default_window() -> i64 {
    DEFAULT_WINDOW
}
const fn default_chunk() -> u32 {
    16_384
}
const fn default_stall_tick() -> u64 {
    20
}

/// Parses the configuration object used by the JSONL CLI and attaches actions.
pub fn workload_from_config(
    config: &str,
    actions: Vec<Action>,
) -> Result<Workload, serde_json::Error> {
    let mut workload: Workload = serde_json::from_str(config)?;
    workload.actions = actions;
    Ok(workload)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SenderPolicy {
    #[default]
    Greedy,
    /// Send at most one DATA frame per runnable stream for each scheduling turn.
    BoundedBurst,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceiverPolicy {
    /// Application consumption and credit updates are explicit workload actions.
    #[default]
    Manual,
    /// Consume each received frame and return equal stream and connection credit.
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
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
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
    ReceiverStall {
        stream_id: u32,
        #[serde(default)]
        at: u64,
    },
    ReceiverResume {
        stream_id: u32,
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
            | Self::ReceiverStall { at, .. }
            | Self::ReceiverResume { at, .. }
            | Self::Close { at, .. } => *at,
        }
    }

    fn stream_id(&self) -> Option<u32> {
        match self {
            Self::AddStream { stream_id, .. }
            | Self::Consume { stream_id, .. }
            | Self::ReceiverStall { stream_id, .. }
            | Self::ReceiverResume { stream_id, .. }
            | Self::Close { stream_id, .. } => Some(*stream_id),
            Self::WindowUpdate { stream_id, .. } => *stream_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    ConnectionWindow,
    StreamWindow,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub record: &'static str,
    pub seq: usize,
    pub tick: u64,
    pub kind: String,
    pub stream_id: Option<u32>,
    pub bytes: u64,
    pub block_reason: Option<BlockReason>,
    pub connection_window_before: i64,
    pub connection_window_after: i64,
    pub stream_window_before: Option<i64>,
    pub stream_window_after: Option<i64>,
}

#[derive(Clone, Copy)]
struct WindowTransition {
    connection_before: i64,
    connection_after: i64,
    stream_before: Option<i64>,
    stream_after: Option<i64>,
}

struct SenderState<'a> {
    streams: &'a mut BTreeMap<u32, Stream>,
    connection: &'a mut i64,
    connection_credit: &'a mut u64,
    sent_total: &'a mut u64,
    cursor: &'a mut usize,
    events: &'a mut Vec<Event>,
}

struct CreditState<'a> {
    streams: &'a mut BTreeMap<u32, Stream>,
    connection: &'a mut i64,
    connection_credit: &'a mut u64,
    events: &'a mut Vec<Event>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamMetrics {
    pub offered_bytes: u64,
    pub sent_bytes: u64,
    pub delivered_bytes: u64,
    pub in_flight_bytes: u64,
    pub queued_bytes: u64,
    pub blocked_ticks: u64,
    pub connection_blocked_ticks: u64,
    pub stream_blocked_ticks: u64,
    pub starvation: bool,
    pub max_stream_window: i64,
    pub window_utilization: f64,
    pub fairness_share: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub elapsed_ticks: u64,
    pub offered_bytes: u64,
    pub sent_bytes: u64,
    pub delivered_bytes: u64,
    pub in_flight_bytes: u64,
    pub total_queued_bytes: u64,
    pub utilization: f64,
    pub delivery_ratio: f64,
    pub jain_fairness_index: f64,
    pub starvation_detected: bool,
    pub average_queue_bytes: f64,
    pub max_queue_bytes: u64,
    pub streams: BTreeMap<u32, StreamMetrics>,
    pub events: Vec<Event>,
}

/// The final JSONL record; events are emitted as preceding JSONL records.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub record: &'static str,
    pub elapsed_ticks: u64,
    pub offered_bytes: u64,
    pub sent_bytes: u64,
    pub delivered_bytes: u64,
    pub in_flight_bytes: u64,
    pub total_queued_bytes: u64,
    pub utilization: f64,
    pub delivery_ratio: f64,
    pub jain_fairness_index: f64,
    pub starvation_detected: bool,
    pub average_queue_bytes: f64,
    pub max_queue_bytes: u64,
    pub streams: BTreeMap<u32, StreamMetrics>,
}

impl Report {
    pub fn summary(&self) -> Summary {
        Summary {
            record: "summary",
            elapsed_ticks: self.elapsed_ticks,
            offered_bytes: self.offered_bytes,
            sent_bytes: self.sent_bytes,
            delivered_bytes: self.delivered_bytes,
            in_flight_bytes: self.in_flight_bytes,
            total_queued_bytes: self.total_queued_bytes,
            utilization: self.utilization,
            delivery_ratio: self.delivery_ratio,
            jain_fairness_index: self.jain_fairness_index,
            starvation_detected: self.starvation_detected,
            average_queue_bytes: self.average_queue_bytes,
            max_queue_bytes: self.max_queue_bytes,
            streams: self.streams.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SimError {
    InvalidWindow(i64),
    InvalidStreamId(u32),
    ZeroIncrement,
    InvalidIncrement(u32),
    WindowOverflow,
    UnknownStream(u32),
    DuplicateStream(u32),
    ClosedStream(u32),
    ReceiverStalled(u32),
    ReceiverAlreadyStalled(u32),
    ReceiverNotStalled(u32),
    InvalidConsume {
        stream_id: u32,
        bytes: u32,
        outstanding: u64,
    },
    TimeWentBackwards,
    HorizonBeforeActions,
    InvalidGeneratedWorkload,
    LimitExceeded(&'static str),
    CounterOverflow,
    AccountingInvariant,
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
    window_credit: u64,
    max_window: i64,
    offered: u64,
    remaining: u64,
    sent: u64,
    delivered: u64,
    blocked: u64,
    connection_blocked: u64,
    stream_blocked: u64,
    block_state: Option<BlockReason>,
    closed: bool,
    receiver_stalled: bool,
    outstanding: u64,
}

impl Stream {
    fn new(window: i64, bytes: u64) -> Self {
        Self {
            window,
            window_credit: window as u64,
            max_window: window,
            offered: bytes,
            remaining: bytes,
            sent: 0,
            delivered: 0,
            blocked: 0,
            connection_blocked: 0,
            stream_blocked: 0,
            block_state: None,
            closed: false,
            receiver_stalled: false,
            outstanding: 0,
        }
    }
}

impl Workload {
    /// Validates initial windows, identifiers, workload size, and configured time bounds.
    pub fn validate(&self) -> Result<(), SimError> {
        if !(0..=MAX_WINDOW).contains(&self.connection_window) {
            return Err(SimError::InvalidWindow(self.connection_window));
        }
        if !(0..=MAX_WINDOW).contains(&self.stream_window) {
            return Err(SimError::InvalidWindow(self.stream_window));
        }
        if self.chunk_size == 0 || self.chunk_size > MAX_FRAME_SIZE {
            return Err(SimError::InvalidGeneratedWorkload);
        }
        if self.actions.len() > MAX_ACTIONS {
            return Err(SimError::LimitExceeded("actions"));
        }

        let mut maximum_explicit_tick = 0;
        let mut add_count = 0usize;
        let mut offered_bound = 0u64;
        for action in &self.actions {
            maximum_explicit_tick = maximum_explicit_tick.max(action.at());
            if action.at() > MAX_TICKS {
                return Err(SimError::LimitExceeded("ticks"));
            }
            if let Some(id) = action.stream_id() {
                validate_stream_id(id)?;
            }
            match action {
                Action::AddStream { bytes, .. } => {
                    add_count += 1;
                    offered_bound = offered_bound
                        .checked_add(*bytes)
                        .ok_or(SimError::CounterOverflow)?;
                }
                Action::WindowUpdate { increment, .. } => validate_increment(*increment)?,
                _ => {}
            }
        }
        if add_count > MAX_STREAMS {
            return Err(SimError::LimitExceeded("streams"));
        }

        if let Some(generated) = &self.generated {
            if generated.stream_count as usize > MAX_STREAMS
                || generated.min_bytes > generated.max_bytes
                || generated.max_arrival_tick > MAX_TICKS
                || generated.max_stall_tick > MAX_TICKS
                || generated.stall_count > 0 && generated.max_stall_tick == 0
            {
                return Err(SimError::InvalidGeneratedWorkload);
            }
            let generated_action_count = (generated.stream_count as usize)
                .checked_mul(
                    1usize.saturating_add((generated.stall_count as usize).saturating_mul(2)),
                )
                .ok_or(SimError::LimitExceeded("actions"))?;
            if self.actions.len().saturating_add(generated_action_count) > MAX_ACTIONS {
                return Err(SimError::LimitExceeded("actions"));
            }
            if add_count.saturating_add(generated.stream_count as usize) > MAX_STREAMS {
                return Err(SimError::LimitExceeded("streams"));
            }
            let stall_span = (generated.stall_count as u64)
                .checked_mul(generated.max_stall_tick.saturating_mul(2))
                .ok_or(SimError::InvalidGeneratedWorkload)?;
            let generated_last_tick = generated
                .max_arrival_tick
                .checked_add(stall_span)
                .ok_or(SimError::InvalidGeneratedWorkload)?;
            if generated_last_tick > MAX_TICKS {
                return Err(SimError::LimitExceeded("ticks"));
            }
            let generated_bytes = generated
                .max_bytes
                .checked_mul(u64::from(generated.stream_count))
                .ok_or(SimError::CounterOverflow)?;
            offered_bound = offered_bound
                .checked_add(generated_bytes)
                .ok_or(SimError::CounterOverflow)?;
        }
        if offered_bound > i64::MAX as u64 {
            return Err(SimError::LimitExceeded("offered bytes"));
        }
        if self
            .horizon_ticks
            .is_some_and(|horizon| horizon > MAX_TICKS)
        {
            return Err(SimError::LimitExceeded("ticks"));
        }
        if self
            .horizon_ticks
            .is_some_and(|horizon| horizon < maximum_explicit_tick)
        {
            return Err(SimError::HorizonBeforeActions);
        }
        Ok(())
    }

    fn actions(&self) -> Vec<Action> {
        let mut actions = self.actions.clone();
        if let Some(generated) = &self.generated {
            let mut rng = rng::Rng::new(self.seed);
            for index in 0..generated.stream_count {
                let stream_id = index * 2 + 1;
                let arrival = rng.range_inclusive(0, generated.max_arrival_tick);
                let bytes = rng.range_inclusive(generated.min_bytes, generated.max_bytes);
                actions.push(Action::AddStream {
                    stream_id,
                    bytes,
                    at: arrival,
                });
                let mut next_start = arrival;
                for _ in 0..generated.stall_count {
                    next_start =
                        next_start.saturating_add(rng.range_inclusive(0, generated.max_stall_tick));
                    let start = next_start;
                    let duration = rng.range_inclusive(1, generated.max_stall_tick);
                    let resume = start.saturating_add(duration);
                    actions.push(Action::ReceiverStall {
                        stream_id,
                        at: start,
                    });
                    actions.push(Action::ReceiverResume {
                        stream_id,
                        at: resume,
                    });
                    next_start = resume;
                }
            }
        }
        actions
    }

    pub fn simulate(&self) -> Result<Report, SimError> {
        self.validate()?;
        let mut actions = self.actions();
        actions.sort_by_key(Action::at);
        let last_action_tick = actions.last().map_or(0, Action::at);
        let horizon = self.horizon_ticks.unwrap_or(last_action_tick);
        if horizon < last_action_tick {
            return Err(SimError::HorizonBeforeActions);
        }
        let mut streams = BTreeMap::<u32, Stream>::new();
        let mut connection = self.connection_window;
        let mut connection_credit = self.connection_window as u64;
        let mut sent_total = 0u64;
        let mut offered_total = 0u64;
        let mut max_queue = 0u64;
        let mut queue_area = 0u128;
        let mut now = 0u64;
        let mut round_robin_cursor = 0usize;
        let mut events = Vec::new();

        let action_count = actions.len();
        for action_index in 0..action_count {
            let action = actions[action_index].clone();
            if action.at() < now {
                return Err(SimError::TimeWentBackwards);
            }
            advance_time(action.at(), &mut now, &mut streams, &mut queue_area)?;

            match action {
                Action::AddStream {
                    stream_id, bytes, ..
                } => {
                    if streams.contains_key(&stream_id) {
                        return Err(SimError::DuplicateStream(stream_id));
                    }
                    offered_total = offered_total
                        .checked_add(bytes)
                        .ok_or(SimError::CounterOverflow)?;
                    streams.insert(stream_id, Stream::new(self.stream_window, bytes));
                    let stream_window = streams.get(&stream_id).map(|s| s.window);
                    emit(
                        &mut events,
                        now,
                        "stream_open",
                        Some(stream_id),
                        bytes,
                        None,
                        WindowTransition {
                            connection_before: connection,
                            connection_after: connection,
                            stream_before: stream_window,
                            stream_after: stream_window,
                        },
                    )?;
                    max_queue = max_queue.max(queue_total(&streams)?);
                }
                Action::Consume {
                    stream_id, bytes, ..
                } => {
                    let s = streams
                        .get_mut(&stream_id)
                        .ok_or(SimError::UnknownStream(stream_id))?;
                    if s.receiver_stalled {
                        return Err(SimError::ReceiverStalled(stream_id));
                    }
                    if u64::from(bytes) > s.outstanding {
                        return Err(SimError::InvalidConsume {
                            stream_id,
                            bytes,
                            outstanding: s.outstanding,
                        });
                    }
                    s.outstanding -= u64::from(bytes);
                    s.delivered = s
                        .delivered
                        .checked_add(u64::from(bytes))
                        .ok_or(SimError::CounterOverflow)?;
                    let stream_window = s.window;
                    emit(
                        &mut events,
                        now,
                        "app_consume",
                        Some(stream_id),
                        u64::from(bytes),
                        None,
                        WindowTransition {
                            connection_before: connection,
                            connection_after: connection,
                            stream_before: Some(stream_window),
                            stream_after: Some(stream_window),
                        },
                    )?;
                }
                Action::WindowUpdate {
                    stream_id,
                    increment,
                    ..
                } => {
                    validate_increment(increment)?;
                    let amount = i64::from(increment);
                    let connection_before = connection;
                    let (stream_before, stream_after) = if let Some(id) = stream_id {
                        let s = streams.get_mut(&id).ok_or(SimError::UnknownStream(id))?;
                        if s.closed {
                            return Err(SimError::ClosedStream(id));
                        }
                        if s.receiver_stalled {
                            return Err(SimError::ReceiverStalled(id));
                        }
                        let before = s.window;
                        s.window = s
                            .window
                            .checked_add(amount)
                            .filter(|value| *value <= MAX_WINDOW)
                            .ok_or(SimError::WindowOverflow)?;
                        s.window_credit = s
                            .window_credit
                            .checked_add(u64::from(increment))
                            .ok_or(SimError::CounterOverflow)?;
                        s.max_window = s.max_window.max(s.window);
                        (Some(before), Some(s.window))
                    } else {
                        connection = connection
                            .checked_add(amount)
                            .filter(|value| *value <= MAX_WINDOW)
                            .ok_or(SimError::WindowOverflow)?;
                        connection_credit = connection_credit
                            .checked_add(u64::from(increment))
                            .ok_or(SimError::CounterOverflow)?;
                        (None, None)
                    };
                    emit(
                        &mut events,
                        now,
                        "window_update",
                        stream_id,
                        u64::from(increment),
                        None,
                        WindowTransition {
                            connection_before,
                            connection_after: connection,
                            stream_before,
                            stream_after,
                        },
                    )?;
                }
                Action::ReceiverStall { stream_id, .. } => {
                    let s = streams
                        .get_mut(&stream_id)
                        .ok_or(SimError::UnknownStream(stream_id))?;
                    if s.closed {
                        return Err(SimError::ClosedStream(stream_id));
                    }
                    if s.receiver_stalled {
                        return Err(SimError::ReceiverAlreadyStalled(stream_id));
                    }
                    s.receiver_stalled = true;
                    let stream_window = s.window;
                    emit(
                        &mut events,
                        now,
                        "receiver_stall",
                        Some(stream_id),
                        0,
                        None,
                        WindowTransition {
                            connection_before: connection,
                            connection_after: connection,
                            stream_before: Some(stream_window),
                            stream_after: Some(stream_window),
                        },
                    )?;
                }
                Action::ReceiverResume { stream_id, .. } => {
                    let s = streams
                        .get_mut(&stream_id)
                        .ok_or(SimError::UnknownStream(stream_id))?;
                    if !s.receiver_stalled {
                        return Err(SimError::ReceiverNotStalled(stream_id));
                    }
                    s.receiver_stalled = false;
                    let stream_window = s.window;
                    emit(
                        &mut events,
                        now,
                        "receiver_resume",
                        Some(stream_id),
                        0,
                        None,
                        WindowTransition {
                            connection_before: connection,
                            connection_after: connection,
                            stream_before: Some(stream_window),
                            stream_after: Some(stream_window),
                        },
                    )?;
                    if self.receiver_policy == ReceiverPolicy::Immediate {
                        return_credit(
                            stream_id,
                            now,
                            &mut streams,
                            &mut connection,
                            &mut connection_credit,
                            &mut events,
                        )?;
                    }
                }
                Action::Close { stream_id, .. } => {
                    let s = streams
                        .get_mut(&stream_id)
                        .ok_or(SimError::UnknownStream(stream_id))?;
                    if s.closed {
                        return Err(SimError::ClosedStream(stream_id));
                    }
                    if s.receiver_stalled {
                        return Err(SimError::ReceiverStalled(stream_id));
                    }
                    s.closed = true;
                    let stream_window = s.window;
                    emit(
                        &mut events,
                        now,
                        "stream_close",
                        Some(stream_id),
                        0,
                        None,
                        WindowTransition {
                            connection_before: connection,
                            connection_after: connection,
                            stream_before: Some(stream_window),
                            stream_after: Some(stream_window),
                        },
                    )?;
                }
            }

            refresh_blocking(&mut streams, connection, now, &mut events)?;
            max_queue = max_queue.max(queue_total(&streams)?);
            // Sending happens after all actions at one tick have been applied. This lets
            // a stall at stream arrival take effect before the first DATA frame.
            let has_later_same_tick =
                action_index + 1 < action_count && actions[action_index + 1].at() == now;
            if !has_later_same_tick {
                run_sender(
                    self,
                    now,
                    SenderState {
                        streams: &mut streams,
                        connection: &mut connection,
                        connection_credit: &mut connection_credit,
                        sent_total: &mut sent_total,
                        cursor: &mut round_robin_cursor,
                        events: &mut events,
                    },
                )?;
                refresh_blocking(&mut streams, connection, now, &mut events)?;
                max_queue = max_queue.max(queue_total(&streams)?);
            }
        }

        advance_time(horizon, &mut now, &mut streams, &mut queue_area)?;
        if connection_credit.checked_sub(sent_total) != Some(connection as u64) {
            return Err(SimError::AccountingInvariant);
        }
        if streams.values().any(|stream| {
            stream.window_credit.checked_sub(stream.sent) != Some(stream.window as u64)
        }) {
            return Err(SimError::AccountingInvariant);
        }
        let offered = sum_streams(&streams, |s| s.offered)?;
        let sent = sum_streams(&streams, |s| s.sent)?;
        let delivered = sum_streams(&streams, |s| s.delivered)?;
        let in_flight = sum_streams(&streams, |s| s.outstanding)?;
        let queued = queue_total(&streams)?;
        if offered != offered_total
            || sent != sent_total
            || offered != sent.checked_add(queued).ok_or(SimError::CounterOverflow)?
            || sent
                != delivered
                    .checked_add(in_flight)
                    .ok_or(SimError::CounterOverflow)?
        {
            return Err(SimError::AccountingInvariant);
        }

        let fairness = jain_index(streams.values().map(|s| s.delivered));
        let metrics: BTreeMap<_, _> = streams
            .into_iter()
            .map(|(id, s)| {
                let starvation = self.starvation_after > 0
                    && s.remaining > 0
                    && s.blocked >= self.starvation_after;
                (
                    id,
                    StreamMetrics {
                        offered_bytes: s.offered,
                        sent_bytes: s.sent,
                        delivered_bytes: s.delivered,
                        in_flight_bytes: s.outstanding,
                        queued_bytes: s.remaining,
                        blocked_ticks: s.blocked,
                        connection_blocked_ticks: s.connection_blocked,
                        stream_blocked_ticks: s.stream_blocked,
                        starvation,
                        max_stream_window: s.max_window,
                        window_utilization: ratio(s.sent, s.window_credit),
                        fairness_share: ratio(s.delivered, delivered),
                    },
                )
            })
            .collect();
        let starvation_detected = metrics.values().any(|m| m.starvation);
        Ok(Report {
            elapsed_ticks: horizon,
            offered_bytes: offered,
            sent_bytes: sent,
            delivered_bytes: delivered,
            in_flight_bytes: in_flight,
            total_queued_bytes: queued,
            utilization: ratio(sent, connection_credit),
            delivery_ratio: ratio(delivered, sent),
            jain_fairness_index: fairness,
            starvation_detected,
            average_queue_bytes: if horizon == 0 {
                queued as f64
            } else {
                queue_area as f64 / horizon as f64
            },
            max_queue_bytes: max_queue,
            streams: metrics,
            events,
        })
    }
}

fn run_sender(workload: &Workload, tick: u64, state: SenderState<'_>) -> Result<(), SimError> {
    let SenderState {
        streams,
        connection,
        connection_credit,
        sent_total,
        cursor,
        events,
    } = state;
    loop {
        let mut ids: Vec<u32> = streams.keys().copied().collect();
        match workload.scheduler {
            Scheduler::RoundRobin if !ids.is_empty() => {
                let shift = *cursor % ids.len();
                ids.rotate_left(shift);
            }
            Scheduler::LowestId => {}
            Scheduler::HighestId => ids.reverse(),
            Scheduler::RoundRobin => {}
        }
        let mut progressed = false;
        for id in ids.iter().copied() {
            let (n, before_connection, before_stream, after_connection, after_stream) = {
                let s = streams.get_mut(&id).expect("scheduler id exists");
                if s.closed || s.remaining == 0 {
                    continue;
                }
                let available = (*connection).min(s.window);
                if available <= 0 {
                    continue;
                }
                let n = s
                    .remaining
                    .min(available as u64)
                    .min(u64::from(workload.chunk_size));
                let before_connection = *connection;
                let before_stream = s.window;
                s.remaining -= n;
                s.sent = s.sent.checked_add(n).ok_or(SimError::CounterOverflow)?;
                s.outstanding = s
                    .outstanding
                    .checked_add(n)
                    .ok_or(SimError::CounterOverflow)?;
                *connection -= n as i64;
                s.window -= n as i64;
                (n, before_connection, before_stream, *connection, s.window)
            };
            *sent_total = sent_total.checked_add(n).ok_or(SimError::CounterOverflow)?;
            emit(
                events,
                tick,
                "data",
                Some(id),
                n,
                None,
                WindowTransition {
                    connection_before: before_connection,
                    connection_after: after_connection,
                    stream_before: Some(before_stream),
                    stream_after: Some(after_stream),
                },
            )?;
            progressed = true;

            if workload.receiver_policy == ReceiverPolicy::Immediate
                && !streams.get(&id).expect("stream exists").receiver_stalled
            {
                let s = streams.get_mut(&id).expect("stream exists");
                s.outstanding -= n;
                s.delivered = s
                    .delivered
                    .checked_add(n)
                    .ok_or(SimError::CounterOverflow)?;
                emit(
                    events,
                    tick,
                    "app_consume",
                    Some(id),
                    n,
                    None,
                    WindowTransition {
                        connection_before: *connection,
                        connection_after: *connection,
                        stream_before: Some(s.window),
                        stream_after: Some(s.window),
                    },
                )?;
                apply_window_update(
                    id,
                    true,
                    n,
                    tick,
                    CreditState {
                        streams: &mut *streams,
                        connection: &mut *connection,
                        connection_credit: &mut *connection_credit,
                        events: &mut *events,
                    },
                )?;
                apply_window_update(
                    id,
                    false,
                    n,
                    tick,
                    CreditState {
                        streams: &mut *streams,
                        connection: &mut *connection,
                        connection_credit: &mut *connection_credit,
                        events: &mut *events,
                    },
                )?;
            }
        }
        if !progressed {
            break;
        }
        if workload.scheduler == Scheduler::RoundRobin && !streams.is_empty() {
            *cursor = (*cursor + 1) % streams.len();
        }
        if workload.sender_policy == SenderPolicy::BoundedBurst {
            break;
        }
    }
    Ok(())
}

fn return_credit(
    stream_id: u32,
    tick: u64,
    streams: &mut BTreeMap<u32, Stream>,
    connection: &mut i64,
    connection_credit: &mut u64,
    events: &mut Vec<Event>,
) -> Result<(), SimError> {
    let amount = streams
        .get(&stream_id)
        .ok_or(SimError::UnknownStream(stream_id))?
        .outstanding;
    if amount == 0 {
        return Ok(());
    }
    {
        let s = streams.get_mut(&stream_id).expect("stream exists");
        s.outstanding = 0;
        s.delivered = s
            .delivered
            .checked_add(amount)
            .ok_or(SimError::CounterOverflow)?;
        emit(
            events,
            tick,
            "app_consume",
            Some(stream_id),
            amount,
            None,
            WindowTransition {
                connection_before: *connection,
                connection_after: *connection,
                stream_before: Some(s.window),
                stream_after: Some(s.window),
            },
        )?;
    }
    apply_window_update(
        stream_id,
        true,
        amount,
        tick,
        CreditState {
            streams,
            connection,
            connection_credit,
            events,
        },
    )?;
    apply_window_update(
        stream_id,
        false,
        amount,
        tick,
        CreditState {
            streams,
            connection,
            connection_credit,
            events,
        },
    )
}

fn apply_window_update(
    stream_id: u32,
    target_stream: bool,
    amount: u64,
    tick: u64,
    state: CreditState<'_>,
) -> Result<(), SimError> {
    let CreditState {
        streams,
        connection,
        connection_credit,
        events,
    } = state;
    let increment = u32::try_from(amount).map_err(|_| SimError::InvalidIncrement(u32::MAX))?;
    validate_increment(increment)?;
    let before_connection = *connection;
    let (stream_before, stream_after, target) = if target_stream {
        let s = streams
            .get_mut(&stream_id)
            .ok_or(SimError::UnknownStream(stream_id))?;
        if s.closed {
            return Err(SimError::ClosedStream(stream_id));
        }
        let before = s.window;
        s.window = s
            .window
            .checked_add(i64::from(increment))
            .filter(|window| *window <= MAX_WINDOW)
            .ok_or(SimError::WindowOverflow)?;
        s.window_credit = s
            .window_credit
            .checked_add(amount)
            .ok_or(SimError::CounterOverflow)?;
        s.max_window = s.max_window.max(s.window);
        (Some(before), Some(s.window), Some(stream_id))
    } else {
        *connection = connection
            .checked_add(i64::from(increment))
            .filter(|window| *window <= MAX_WINDOW)
            .ok_or(SimError::WindowOverflow)?;
        *connection_credit = connection_credit
            .checked_add(amount)
            .ok_or(SimError::CounterOverflow)?;
        (None, None, None)
    };
    emit(
        events,
        tick,
        "window_update",
        target,
        amount,
        None,
        WindowTransition {
            connection_before: before_connection,
            connection_after: *connection,
            stream_before,
            stream_after,
        },
    )
}

fn refresh_blocking(
    streams: &mut BTreeMap<u32, Stream>,
    connection: i64,
    tick: u64,
    events: &mut Vec<Event>,
) -> Result<(), SimError> {
    let ids: Vec<u32> = streams.keys().copied().collect();
    for id in ids {
        let s = streams.get_mut(&id).expect("stream id exists");
        let next_reason = if s.closed || s.remaining == 0 {
            None
        } else if connection <= 0 {
            Some(BlockReason::ConnectionWindow)
        } else if s.window <= 0 {
            Some(BlockReason::StreamWindow)
        } else {
            None
        };
        let previous = s.block_state;
        if previous == next_reason {
            continue;
        }
        if let Some(reason) = previous {
            emit(
                events,
                tick,
                "writer_unblocked",
                Some(id),
                0,
                Some(reason),
                WindowTransition {
                    connection_before: connection,
                    connection_after: connection,
                    stream_before: Some(s.window),
                    stream_after: Some(s.window),
                },
            )?;
        }
        s.block_state = next_reason;
        if let Some(reason) = next_reason {
            emit(
                events,
                tick,
                "writer_blocked",
                Some(id),
                0,
                Some(reason),
                WindowTransition {
                    connection_before: connection,
                    connection_after: connection,
                    stream_before: Some(s.window),
                    stream_after: Some(s.window),
                },
            )?;
        }
    }
    Ok(())
}

fn advance_time(
    target: u64,
    now: &mut u64,
    streams: &mut BTreeMap<u32, Stream>,
    queue_area: &mut u128,
) -> Result<(), SimError> {
    if target < *now {
        return Err(SimError::TimeWentBackwards);
    }
    let delta = target - *now;
    if delta == 0 {
        return Ok(());
    }
    let queued = queue_total(streams)?;
    *queue_area = queue_area
        .checked_add(u128::from(queued) * u128::from(delta))
        .ok_or(SimError::CounterOverflow)?;
    for stream in streams.values_mut() {
        if let Some(reason) = stream.block_state {
            stream.blocked = stream
                .blocked
                .checked_add(delta)
                .ok_or(SimError::CounterOverflow)?;
            match reason {
                BlockReason::ConnectionWindow => {
                    stream.connection_blocked = stream
                        .connection_blocked
                        .checked_add(delta)
                        .ok_or(SimError::CounterOverflow)?;
                }
                BlockReason::StreamWindow => {
                    stream.stream_blocked = stream
                        .stream_blocked
                        .checked_add(delta)
                        .ok_or(SimError::CounterOverflow)?;
                }
            }
        }
    }
    *now = target;
    Ok(())
}

fn emit(
    events: &mut Vec<Event>,
    tick: u64,
    kind: &str,
    stream_id: Option<u32>,
    bytes: u64,
    block_reason: Option<BlockReason>,
    transition: WindowTransition,
) -> Result<(), SimError> {
    if events.len() >= MAX_EVENTS {
        return Err(SimError::LimitExceeded("events"));
    }
    events.push(Event {
        record: "event",
        seq: events.len(),
        tick,
        kind: kind.to_owned(),
        stream_id,
        bytes,
        block_reason,
        connection_window_before: transition.connection_before,
        connection_window_after: transition.connection_after,
        stream_window_before: transition.stream_before,
        stream_window_after: transition.stream_after,
    });
    Ok(())
}

fn validate_stream_id(id: u32) -> Result<(), SimError> {
    if id == 0 || id > 0x7fff_ffff {
        return Err(SimError::InvalidStreamId(id));
    }
    Ok(())
}

fn validate_increment(increment: u32) -> Result<(), SimError> {
    if increment == 0 {
        return Err(SimError::ZeroIncrement);
    }
    if i64::from(increment) > MAX_WINDOW {
        return Err(SimError::InvalidIncrement(increment));
    }
    Ok(())
}

fn queue_total(streams: &BTreeMap<u32, Stream>) -> Result<u64, SimError> {
    sum_streams(streams, |stream| stream.remaining)
}

fn sum_streams(
    streams: &BTreeMap<u32, Stream>,
    field: impl Fn(&Stream) -> u64,
) -> Result<u64, SimError> {
    streams.values().try_fold(0u64, |sum, stream| {
        sum.checked_add(field(stream))
            .ok_or(SimError::CounterOverflow)
    })
}

fn ratio(numerator: u64, denominator: u64) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

fn jain_index(delivered: impl Iterator<Item = u64>) -> f64 {
    let values: Vec<u64> = delivered.collect();
    if values.is_empty() || values.iter().all(|value| *value == 0) {
        return 1.0;
    }
    let sum: f64 = values.iter().map(|value| *value as f64).sum();
    let squares: f64 = values
        .iter()
        .map(|value| {
            let value = *value as f64;
            value * value
        })
        .sum();
    sum * sum / (values.len() as f64 * squares)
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
            horizon_ticks: None,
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
            horizon_ticks: None,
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
    fn connection_exhaustion_blocks_all_streams_and_reconciles_bytes() {
        let workload = Workload {
            connection_window: 4_000,
            stream_window: 4_000,
            chunk_size: 2_000,
            starvation_after: 2,
            horizon_ticks: Some(5),
            seed: 0,
            sender_policy: SenderPolicy::Greedy,
            receiver_policy: ReceiverPolicy::Manual,
            scheduler: Scheduler::RoundRobin,
            generated: None,
            actions: vec![
                Action::AddStream {
                    stream_id: 1,
                    bytes: 10_000,
                    at: 0,
                },
                Action::AddStream {
                    stream_id: 3,
                    bytes: 10_000,
                    at: 0,
                },
            ],
        };
        let report = workload.simulate().unwrap();
        assert_eq!(report.sent_bytes, 4_000);
        assert_eq!(report.delivered_bytes, 0);
        assert_eq!(report.in_flight_bytes, 4_000);
        assert_eq!(report.total_queued_bytes, 16_000);
        assert_eq!(
            report.offered_bytes,
            report.sent_bytes + report.total_queued_bytes
        );
        assert!(report
            .events
            .iter()
            .any(|event| event.block_reason == Some(BlockReason::ConnectionWindow)));
    }

    #[test]
    fn invalid_window_updates_and_accounting_actions_are_rejected() {
        for increment in [0, MAX_WINDOW as u32 + 1] {
            let workload = Workload {
                connection_window: 1,
                stream_window: 1,
                chunk_size: 1,
                starvation_after: 0,
                horizon_ticks: None,
                seed: 0,
                sender_policy: SenderPolicy::default(),
                receiver_policy: ReceiverPolicy::default(),
                scheduler: Scheduler::default(),
                generated: None,
                actions: vec![Action::WindowUpdate {
                    stream_id: None,
                    increment,
                    at: 0,
                }],
            };
            assert!(workload.simulate().is_err());
        }
        let overflow = Workload {
            connection_window: MAX_WINDOW,
            stream_window: 1,
            chunk_size: 1,
            starvation_after: 0,
            horizon_ticks: None,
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
        assert_eq!(overflow.simulate().unwrap_err(), SimError::WindowOverflow);
    }

    #[test]
    fn immediate_receiver_returns_credit_and_stalls_are_seeded() {
        let mut workload = Workload {
            connection_window: 4,
            stream_window: 4,
            chunk_size: 2,
            starvation_after: 0,
            horizon_ticks: Some(12),
            seed: 71,
            sender_policy: SenderPolicy::Greedy,
            receiver_policy: ReceiverPolicy::Immediate,
            scheduler: Scheduler::RoundRobin,
            generated: Some(GeneratedWorkload {
                stream_count: 1,
                min_bytes: 12,
                max_bytes: 12,
                max_arrival_tick: 0,
                stall_count: 1,
                max_stall_tick: 4,
            }),
            actions: vec![],
        };
        let first = workload.simulate().unwrap();
        assert_eq!(first.sent_bytes, 12);
        assert_eq!(first.delivered_bytes, 12);
        assert!(first
            .events
            .iter()
            .any(|event| event.kind == "receiver_stall"));
        assert!(first
            .events
            .iter()
            .any(|event| event.kind == "receiver_resume"));
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&workload.simulate().unwrap()).unwrap()
        );
        workload.seed += 1;
        assert_ne!(
            serde_json::to_vec(&first.events).unwrap(),
            serde_json::to_vec(&workload.simulate().unwrap().events).unwrap()
        );
    }

    #[test]
    fn scheduler_exposes_stream_window_isolation_and_horizon_blocking() {
        let workload = Workload {
            connection_window: 20,
            stream_window: 3,
            chunk_size: 3,
            starvation_after: 2,
            horizon_ticks: Some(5),
            seed: 0,
            sender_policy: SenderPolicy::Greedy,
            receiver_policy: ReceiverPolicy::Manual,
            scheduler: Scheduler::LowestId,
            generated: None,
            actions: vec![
                Action::AddStream {
                    stream_id: 1,
                    bytes: 9,
                    at: 0,
                },
                Action::AddStream {
                    stream_id: 3,
                    bytes: 9,
                    at: 0,
                },
            ],
        };
        let report = workload.simulate().unwrap();
        assert_eq!(report.streams[&1].sent_bytes, 3);
        assert_eq!(report.streams[&3].sent_bytes, 3);
        assert_eq!(report.streams[&1].stream_blocked_ticks, 5);
        assert_eq!(report.streams[&3].stream_blocked_ticks, 5);
        assert!(report.starvation_detected);
    }
}
