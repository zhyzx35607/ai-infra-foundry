//! Deterministic packet-level congestion-control simulation.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};

pub const OUTPUT_VERSION: u32 = 1;
const MSS: u64 = 1200;
const MICROSECONDS_PER_MILLISECOND: u64 = 1_000;
const MAX_DURATION_MS: u64 = 86_400_000;
const MAX_FLOWS: usize = 4_096;
const MAX_QUEUE_PACKETS: u32 = 1_000_000;
const MAX_EVENTS: usize = 2_000_000;
const MAX_PROCESSED_EVENTS: u64 = 20_000_000;
const MAX_PACKET_STATES: usize = 2_000_000;
const PACKET_THRESHOLD: u64 = 3;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Reno,
    Cubic,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub seed: u64,
    pub duration_ms: u64,
    pub bandwidth_mbps: f64,
    pub base_rtt_ms: u64,
    #[serde(default)]
    pub jitter_ms: u64,
    #[serde(default)]
    pub loss_ppm: u32,
    #[serde(default = "default_ack_every")]
    pub ack_every: u32,
    #[serde(default = "default_ack_delay")]
    pub ack_delay_ms: u64,
    #[serde(default = "default_queue")]
    pub queue_packets: u32,
    #[serde(default)]
    pub flows: Vec<FlowSpec>,
}

fn default_ack_every() -> u32 {
    2
}

fn default_ack_delay() -> u64 {
    25
}

fn default_queue() -> u32 {
    100
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FlowSpec {
    pub id: u32,
    pub policy: Policy,
    #[serde(default = "default_start")]
    pub start_ms: u64,
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

fn default_start() -> u64 {
    0
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct FlowMetrics {
    pub policy: Policy,
    /// All payload bytes transmitted, including retransmission attempts.
    pub bytes_sent: u64,
    /// Unique payload bytes acknowledged before the simulation horizon.
    pub goodput_bytes: u64,
    pub retransmissions: u64,
    pub loss_packets: u64,
    pub mean_rtt_ms: f64,
    pub cwnd_bytes: u64,
    pub throughput_mbps: f64,
    pub goodput_mbps: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u32,
    pub seed: u64,
    pub elapsed_ms: u64,
    pub throughput_mbps: f64,
    pub goodput_mbps: f64,
    pub mean_rtt_ms: f64,
    pub retransmissions: u64,
    pub jain_fairness: f64,
    pub flows: BTreeMap<u32, FlowMetrics>,
}

#[derive(Debug)]
pub enum SimError {
    Invalid(String),
    EventLimit,
    WorkLimit,
    PacketLimit,
}

impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid scenario: {message}"),
            Self::EventLimit => write!(f, "event queue limit exceeded"),
            Self::WorkLimit => write!(f, "processed event limit exceeded"),
            Self::PacketLimit => write!(f, "packet state limit exceeded"),
        }
    }
}

impl std::error::Error for SimError {}

#[derive(Clone)]
struct Flow {
    spec: FlowSpec,
    cwnd: f64,
    ssthresh: f64,
    inflight: u64,
    bytes_sent: u64,
    new_bytes_sent: u64,
    goodput_bytes: u64,
    retransmissions: u64,
    loss_packets: u64,
    rtt_sum_us: u64,
    rtt_samples: u64,
    next_data_id: u64,
    next_packet_number: u64,
    delivered_data: HashSet<u64>,
    retry_queue: VecDeque<RetryPacket>,
    pending_acks: Vec<u64>,
    ack_timer_generation: u64,
    send_scheduled: bool,
    cubic_epoch_start_us: Option<u64>,
    cubic_wmax_packets: f64,
    recovery_until_us: u64,
}

#[derive(Clone, Copy)]
struct RetryPacket {
    data_id: u64,
    bytes: u64,
    attempt: u8,
}

#[derive(Clone, Copy)]
struct Packet {
    flow_id: u32,
    data_id: u64,
    packet_number: u64,
    bytes: u64,
    sent_at_us: u64,
    attempt: u8,
}

#[derive(Clone, Copy)]
struct AckTiming {
    return_path_us: u64,
    jitter_us: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum EventKind {
    Send,
    Receive(u64),
    Ack(u64),
    AckFlush(u64),
    Timeout(u64),
}

type EventQueue = BinaryHeap<Reverse<(u64, u64, u32, EventKind)>>;

fn schedule(
    queue: &mut EventQueue,
    time_us: u64,
    sequence: &mut u64,
    flow_id: u32,
    kind: EventKind,
) -> Result<(), SimError> {
    if queue.len() >= MAX_EVENTS {
        return Err(SimError::EventLimit);
    }
    queue.push(Reverse((time_us, *sequence, flow_id, kind)));
    *sequence += 1;
    Ok(())
}

fn schedule_send(
    flows: &mut BTreeMap<u32, Flow>,
    queue: &mut EventQueue,
    time_us: u64,
    sequence: &mut u64,
    flow_id: u32,
) -> Result<(), SimError> {
    let flow = flows.get_mut(&flow_id).expect("known flow");
    if !flow.send_scheduled {
        flow.send_scheduled = true;
        schedule(queue, time_us, sequence, flow_id, EventKind::Send)?;
    }
    Ok(())
}

impl Scenario {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.duration_ms == 0 || self.duration_ms > MAX_DURATION_MS {
            return Err(SimError::Invalid(format!(
                "duration_ms must be between 1 and {MAX_DURATION_MS}"
            )));
        }
        if !self.bandwidth_mbps.is_finite()
            || !(0.001..=1_000_000.0).contains(&self.bandwidth_mbps)
            || self.base_rtt_ms == 0
            || self.base_rtt_ms > 60_000
            || self.jitter_ms > 60_000
            || self.ack_delay_ms > 60_000
        {
            return Err(SimError::Invalid(
                "bandwidth must be 0.001..=1000000 Mbps and RTT, jitter, and ACK delay must be within supported bounds".into(),
            ));
        }
        if self.loss_ppm > 1_000_000 || self.ack_every == 0 {
            return Err(SimError::Invalid(
                "loss_ppm must be <= 1000000 and ack_every must be positive".into(),
            ));
        }
        if self.queue_packets > MAX_QUEUE_PACKETS {
            return Err(SimError::Invalid(format!(
                "queue_packets must be <= {MAX_QUEUE_PACKETS}"
            )));
        }
        if self.flows.is_empty() || self.flows.len() > MAX_FLOWS {
            return Err(SimError::Invalid(format!(
                "flow count must be between 1 and {MAX_FLOWS}"
            )));
        }
        let mut ids = HashSet::with_capacity(self.flows.len());
        if self
            .flows
            .iter()
            .any(|flow| flow.id == 0 || !ids.insert(flow.id) || flow.start_ms > self.duration_ms)
        {
            return Err(SimError::Invalid(
                "flow ids must be unique and nonzero, with start_ms no later than duration_ms"
                    .into(),
            ));
        }
        Ok(())
    }

    pub fn simulate(&self) -> Result<Report, SimError> {
        self.validate()?;
        let initial_cwnd = 10.0 * MSS as f64;
        let mut flows: BTreeMap<u32, Flow> = self
            .flows
            .iter()
            .map(|spec| {
                (
                    spec.id,
                    Flow {
                        spec: spec.clone(),
                        cwnd: initial_cwnd,
                        ssthresh: f64::INFINITY,
                        inflight: 0,
                        bytes_sent: 0,
                        new_bytes_sent: 0,
                        goodput_bytes: 0,
                        retransmissions: 0,
                        loss_packets: 0,
                        rtt_sum_us: 0,
                        rtt_samples: 0,
                        next_data_id: 1,
                        next_packet_number: 1,
                        delivered_data: HashSet::new(),
                        retry_queue: VecDeque::new(),
                        pending_acks: Vec::new(),
                        ack_timer_generation: 0,
                        send_scheduled: false,
                        cubic_epoch_start_us: None,
                        cubic_wmax_packets: initial_cwnd / MSS as f64,
                        recovery_until_us: 0,
                    },
                )
            })
            .collect();

        let horizon_us = self.duration_ms * MICROSECONDS_PER_MILLISECOND;
        let base_rtt_us = self.base_rtt_ms * MICROSECONDS_PER_MILLISECOND;
        let jitter_us = self.jitter_ms * MICROSECONDS_PER_MILLISECOND;
        let ack_delay_us = self.ack_delay_ms * MICROSECONDS_PER_MILLISECOND;
        let serialization_us = (MSS as f64 * 8.0 / self.bandwidth_mbps).ceil() as u64;
        let mut queue = EventQueue::new();
        let mut sequence = 0;
        let mut packet_id = 1u64;
        let mut packets: HashMap<u64, Packet> = HashMap::new();
        let mut queue_departures = BinaryHeap::<Reverse<u64>>::new();
        let mut rng = self.seed;
        let mut link_free_us = 0u64;
        let mut queue_depth = 0u32;
        let mut tracked_packet_states = 0usize;
        let mut processed_events = 0u64;

        for flow in &self.flows {
            schedule_send(
                &mut flows,
                &mut queue,
                flow.start_ms * MICROSECONDS_PER_MILLISECOND,
                &mut sequence,
                flow.id,
            )?;
        }

        while let Some(Reverse((at_us, _, flow_id, kind))) = queue.pop() {
            if at_us > horizon_us {
                break;
            }
            processed_events += 1;
            if processed_events > MAX_PROCESSED_EVENTS {
                return Err(SimError::WorkLimit);
            }

            match kind {
                EventKind::Send => {
                    let flow = flows.get_mut(&flow_id).expect("known flow");
                    flow.send_scheduled = false;
                    let retry = flow.retry_queue.front().copied();
                    let (data_id, bytes, attempt) = if let Some(retry) = retry {
                        (retry.data_id, retry.bytes, retry.attempt)
                    } else {
                        let remaining = match flow.spec.max_bytes {
                            Some(limit) => limit.saturating_sub(flow.new_bytes_sent),
                            None => MSS,
                        };
                        if remaining == 0 {
                            continue;
                        }
                        let bytes = remaining.min(MSS);
                        let data_id = flow.next_data_id;
                        flow.next_data_id += 1;
                        flow.new_bytes_sent = flow.new_bytes_sent.saturating_add(bytes);
                        (data_id, bytes, 0)
                    };

                    if flow.inflight.saturating_add(bytes) as f64 > flow.cwnd {
                        if attempt == 0 {
                            flow.new_bytes_sent = flow.new_bytes_sent.saturating_sub(bytes);
                            flow.next_data_id = flow.next_data_id.saturating_sub(1);
                        }
                        continue;
                    }
                    while queue_departures
                        .peek()
                        .is_some_and(|Reverse(departure_us)| *departure_us <= at_us)
                    {
                        queue_departures.pop();
                        queue_depth = queue_depth.saturating_sub(1);
                    }
                    if attempt > 0 {
                        flow.retry_queue.pop_front();
                        flow.retransmissions = flow.retransmissions.saturating_add(1);
                    }
                    flow.bytes_sent = flow.bytes_sent.saturating_add(bytes);
                    flow.inflight = flow.inflight.saturating_add(bytes);
                    let packet_number = flow.next_packet_number;
                    flow.next_packet_number = flow.next_packet_number.saturating_add(1);
                    let cwnd = flow.cwnd;
                    let retry_pending = !flow.retry_queue.is_empty();
                    let more_data = flow
                        .spec
                        .max_bytes
                        .is_none_or(|limit| flow.new_bytes_sent < limit);

                    if attempt == 0 && tracked_packet_states >= MAX_PACKET_STATES {
                        return Err(SimError::PacketLimit);
                    }
                    if attempt == 0 {
                        tracked_packet_states += 1;
                    }
                    let current_packet_id = packet_id;
                    packet_id = packet_id.saturating_add(1);
                    packets.insert(
                        current_packet_id,
                        Packet {
                            flow_id,
                            data_id,
                            packet_number,
                            bytes,
                            sent_at_us: at_us,
                            attempt,
                        },
                    );
                    schedule(
                        &mut queue,
                        at_us.saturating_add(packet_timeout_us(
                            base_rtt_us,
                            jitter_us,
                            ack_delay_us,
                            attempt,
                        )),
                        &mut sequence,
                        flow_id,
                        EventKind::Timeout(current_packet_id),
                    )?;

                    let start_us = at_us.max(link_free_us);
                    let waiting = start_us > at_us;
                    let queue_dropped = waiting && queue_depth >= self.queue_packets;
                    if !queue_dropped {
                        if waiting {
                            queue_depth = queue_depth.saturating_add(1);
                            queue_departures.push(Reverse(start_us));
                        }
                        let packet_serialization_us =
                            (bytes as f64 * 8.0 / self.bandwidth_mbps).ceil() as u64;
                        let finish_us = start_us.saturating_add(packet_serialization_us.max(1));
                        link_free_us = finish_us;
                        if next_random(&mut rng) % 1_000_000 >= u64::from(self.loss_ppm) {
                            let outbound_jitter = random_delay(&mut rng, jitter_us);
                            schedule(
                                &mut queue,
                                finish_us
                                    .saturating_add(base_rtt_us / 2)
                                    .saturating_add(outbound_jitter),
                                &mut sequence,
                                flow_id,
                                EventKind::Receive(current_packet_id),
                            )?;
                        }
                    }

                    let pacing_us = pacing_interval_us(base_rtt_us, serialization_us, cwnd, bytes);
                    if retry_pending || more_data {
                        schedule_send(
                            &mut flows,
                            &mut queue,
                            at_us.saturating_add(pacing_us),
                            &mut sequence,
                            flow_id,
                        )?;
                    }
                }
                EventKind::Receive(received_packet_id) => {
                    if !packets.contains_key(&received_packet_id) {
                        continue;
                    }
                    let flow = flows.get_mut(&flow_id).expect("known flow");
                    if flow.pending_acks.is_empty() {
                        flow.ack_timer_generation = flow.ack_timer_generation.saturating_add(1);
                        schedule(
                            &mut queue,
                            at_us.saturating_add(ack_delay_us),
                            &mut sequence,
                            flow_id,
                            EventKind::AckFlush(flow.ack_timer_generation),
                        )?;
                    }
                    flow.pending_acks.push(received_packet_id);
                    if flow.pending_acks.len() >= self.ack_every as usize {
                        flush_ack_batch(
                            flow,
                            &mut queue,
                            at_us,
                            AckTiming {
                                return_path_us: base_rtt_us / 2,
                                jitter_us,
                            },
                            &mut rng,
                            &mut sequence,
                            flow_id,
                        )?;
                    }
                }
                EventKind::AckFlush(generation) => {
                    let flow = flows.get_mut(&flow_id).expect("known flow");
                    if flow.ack_timer_generation == generation && !flow.pending_acks.is_empty() {
                        flush_ack_batch(
                            flow,
                            &mut queue,
                            at_us,
                            AckTiming {
                                return_path_us: base_rtt_us / 2,
                                jitter_us,
                            },
                            &mut rng,
                            &mut sequence,
                            flow_id,
                        )?;
                    }
                }
                EventKind::Ack(acknowledged_packet_id) => {
                    let Some(packet) = packets.remove(&acknowledged_packet_id) else {
                        continue;
                    };
                    let flow = flows.get_mut(&packet.flow_id).expect("known packet flow");
                    flow.inflight = flow.inflight.saturating_sub(packet.bytes);
                    flow.rtt_sum_us = flow
                        .rtt_sum_us
                        .saturating_add(at_us.saturating_sub(packet.sent_at_us));
                    flow.rtt_samples = flow.rtt_samples.saturating_add(1);
                    if flow.delivered_data.insert(packet.data_id) {
                        flow.goodput_bytes = flow.goodput_bytes.saturating_add(packet.bytes);
                        grow_window(flow, at_us, packet.bytes);
                    } else {
                        tracked_packet_states = tracked_packet_states.saturating_sub(1);
                    }
                    let lost_packet_ids =
                        packet_threshold_losses(&packets, packet.flow_id, packet.packet_number);
                    for lost_packet_id in lost_packet_ids {
                        let Some(lost_packet) = packets.remove(&lost_packet_id) else {
                            continue;
                        };
                        flow.inflight = flow.inflight.saturating_sub(lost_packet.bytes);
                        if flow.delivered_data.contains(&lost_packet.data_id) {
                            tracked_packet_states = tracked_packet_states.saturating_sub(1);
                        } else {
                            flow.loss_packets = flow.loss_packets.saturating_add(1);
                            apply_congestion_loss(flow, at_us, base_rtt_us);
                            flow.retry_queue.push_back(RetryPacket {
                                data_id: lost_packet.data_id,
                                bytes: lost_packet.bytes,
                                attempt: lost_packet.attempt.saturating_add(1),
                            });
                        }
                    }
                    schedule_send(&mut flows, &mut queue, at_us, &mut sequence, packet.flow_id)?;
                }
                EventKind::Timeout(timed_out_packet_id) => {
                    let Some(packet) = packets.remove(&timed_out_packet_id) else {
                        continue;
                    };
                    let flow = flows.get_mut(&packet.flow_id).expect("known packet flow");
                    flow.inflight = flow.inflight.saturating_sub(packet.bytes);
                    if !flow.delivered_data.contains(&packet.data_id) {
                        flow.loss_packets = flow.loss_packets.saturating_add(1);
                        apply_congestion_loss(flow, at_us, base_rtt_us);
                        flow.retry_queue.push_back(RetryPacket {
                            data_id: packet.data_id,
                            bytes: packet.bytes,
                            attempt: packet.attempt.saturating_add(1),
                        });
                        schedule_send(
                            &mut flows,
                            &mut queue,
                            at_us,
                            &mut sequence,
                            packet.flow_id,
                        )?;
                    } else {
                        tracked_packet_states = tracked_packet_states.saturating_sub(1);
                    }
                }
            }
        }

        Ok(build_report(&flows, self.seed, self.duration_ms))
    }
}

fn flush_ack_batch(
    flow: &mut Flow,
    queue: &mut EventQueue,
    received_at_us: u64,
    timing: AckTiming,
    rng: &mut u64,
    sequence: &mut u64,
    flow_id: u32,
) -> Result<(), SimError> {
    let acknowledgements = std::mem::take(&mut flow.pending_acks);
    flow.ack_timer_generation = flow.ack_timer_generation.saturating_add(1);
    for packet_id in acknowledgements {
        let return_jitter = random_delay(rng, timing.jitter_us);
        schedule(
            queue,
            received_at_us
                .saturating_add(timing.return_path_us)
                .saturating_add(return_jitter),
            sequence,
            flow_id,
            EventKind::Ack(packet_id),
        )?;
    }
    Ok(())
}

fn packet_timeout_us(base_rtt_us: u64, jitter_us: u64, ack_delay_us: u64, attempt: u8) -> u64 {
    let initial = base_rtt_us
        .saturating_add(jitter_us.saturating_mul(2))
        .saturating_add(ack_delay_us)
        .saturating_add(MICROSECONDS_PER_MILLISECOND);
    initial.saturating_mul(1u64 << attempt.min(20))
}

fn packet_threshold_losses(
    packets: &HashMap<u64, Packet>,
    flow_id: u32,
    largest_acked: u64,
) -> Vec<u64> {
    let Some(lost_through) = largest_acked.checked_sub(PACKET_THRESHOLD) else {
        return Vec::new();
    };
    let mut candidates: Vec<(u64, u64)> = packets
        .iter()
        .filter(|(_, packet)| packet.flow_id == flow_id && packet.packet_number <= lost_through)
        .map(|(packet_id, packet)| (packet.packet_number, *packet_id))
        .collect();
    candidates.sort_unstable();
    candidates
        .into_iter()
        .map(|(_, packet_id)| packet_id)
        .collect()
}

fn pacing_interval_us(base_rtt_us: u64, serialization_us: u64, cwnd: f64, bytes: u64) -> u64 {
    let interval = (base_rtt_us as f64 * bytes as f64 / cwnd).ceil() as u64;
    interval.max(serialization_us).max(1)
}

fn random_delay(state: &mut u64, maximum_us: u64) -> u64 {
    if maximum_us == 0 {
        0
    } else {
        next_random(state) % maximum_us.saturating_add(1)
    }
}

fn grow_window(flow: &mut Flow, now_us: u64, acknowledged_bytes: u64) {
    if flow.cwnd < flow.ssthresh {
        flow.cwnd += acknowledged_bytes as f64;
    } else if flow.spec.policy == Policy::Reno {
        flow.cwnd += MSS as f64 * acknowledged_bytes as f64 / flow.cwnd;
    } else {
        let Some(epoch_start_us) = flow.cubic_epoch_start_us else {
            flow.cubic_epoch_start_us = Some(now_us);
            return;
        };
        let elapsed_seconds = now_us.saturating_sub(epoch_start_us) as f64 / 1_000_000.0;
        let k = (flow.cubic_wmax_packets * 0.3 / 0.4).cbrt();
        let target_packets = flow.cubic_wmax_packets + 0.4 * (elapsed_seconds - k).powi(3);
        let cwnd_packets = flow.cwnd / MSS as f64;
        let increase_packets = (target_packets - cwnd_packets).max(1.0) / cwnd_packets;
        flow.cwnd += MSS as f64 * increase_packets * (acknowledged_bytes as f64 / MSS as f64);
    }
}

fn apply_congestion_loss(flow: &mut Flow, now_us: u64, base_rtt_us: u64) {
    if now_us < flow.recovery_until_us {
        return;
    }
    let beta = if flow.spec.policy == Policy::Reno {
        0.5
    } else {
        0.7
    };
    if flow.spec.policy == Policy::Cubic {
        flow.cubic_wmax_packets = flow.cwnd / MSS as f64;
        flow.cubic_epoch_start_us = None;
    }
    flow.ssthresh = (flow.cwnd * beta).max(2.0 * MSS as f64);
    flow.cwnd = 2.0 * MSS as f64;
    flow.recovery_until_us = now_us.saturating_add(base_rtt_us);
}

fn build_report(flows: &BTreeMap<u32, Flow>, seed: u64, duration_ms: u64) -> Report {
    let elapsed_seconds = duration_ms as f64 / 1_000.0;
    let metrics: BTreeMap<u32, FlowMetrics> = flows
        .iter()
        .map(|(id, flow)| {
            let mean_rtt_ms = if flow.rtt_samples == 0 {
                0.0
            } else {
                flow.rtt_sum_us as f64 / flow.rtt_samples as f64 / 1_000.0
            };
            let throughput_mbps = flow.bytes_sent as f64 * 8.0 / (elapsed_seconds * 1_000_000.0);
            let goodput_mbps = flow.goodput_bytes as f64 * 8.0 / (elapsed_seconds * 1_000_000.0);
            (
                *id,
                FlowMetrics {
                    policy: flow.spec.policy,
                    bytes_sent: flow.bytes_sent,
                    goodput_bytes: flow.goodput_bytes,
                    retransmissions: flow.retransmissions,
                    loss_packets: flow.loss_packets,
                    mean_rtt_ms,
                    cwnd_bytes: flow.cwnd as u64,
                    throughput_mbps,
                    goodput_mbps,
                },
            )
        })
        .collect();
    let throughput_mbps = metrics.values().map(|metric| metric.throughput_mbps).sum();
    let goodput_mbps = metrics.values().map(|metric| metric.goodput_mbps).sum();
    let rates: Vec<f64> = metrics.values().map(|metric| metric.goodput_mbps).collect();
    let sum_rates: f64 = rates.iter().sum();
    let sum_squared_rates: f64 = rates.iter().map(|rate| rate * rate).sum();
    let fairness = if sum_squared_rates == 0.0 {
        1.0
    } else {
        sum_rates * sum_rates / (rates.len() as f64 * sum_squared_rates)
    };
    let total_rtt_us: u64 = flows.values().map(|flow| flow.rtt_sum_us).sum();
    let total_rtt_samples: u64 = flows.values().map(|flow| flow.rtt_samples).sum();

    Report {
        schema_version: OUTPUT_VERSION,
        seed,
        elapsed_ms: duration_ms,
        throughput_mbps,
        goodput_mbps,
        mean_rtt_ms: if total_rtt_samples == 0 {
            0.0
        } else {
            total_rtt_us as f64 / total_rtt_samples as f64 / 1_000.0
        },
        retransmissions: metrics.values().map(|metric| metric.retransmissions).sum(),
        jain_fairness: fairness,
        flows: metrics,
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario(loss_ppm: u32, duration_ms: u64) -> Scenario {
        Scenario {
            seed: 7,
            duration_ms,
            bandwidth_mbps: 20.0,
            base_rtt_ms: 40,
            jitter_ms: 4,
            loss_ppm,
            ack_every: 2,
            ack_delay_ms: 10,
            queue_packets: 30,
            flows: vec![
                FlowSpec {
                    id: 1,
                    policy: Policy::Reno,
                    start_ms: 0,
                    max_bytes: None,
                },
                FlowSpec {
                    id: 2,
                    policy: Policy::Cubic,
                    start_ms: 0,
                    max_bytes: None,
                },
            ],
        }
    }

    #[test]
    fn same_seed_is_reproducible_and_reports_both_policies() {
        let scenario = scenario(1_000, 500);
        let first = scenario.simulate().unwrap();
        let second = scenario.simulate().unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(first.schema_version, OUTPUT_VERSION);
        assert_eq!(first.flows[&1].policy, Policy::Reno);
        assert_eq!(first.flows[&2].policy, Policy::Cubic);
        assert!((0.0..=1.0).contains(&first.jain_fairness));
        assert!(first.throughput_mbps >= first.goodput_mbps);
    }

    #[test]
    fn full_packet_loss_cannot_produce_goodput() {
        let report = scenario(1_000_000, 500).simulate().unwrap();
        assert_eq!(report.goodput_mbps, 0.0);
        assert!(report.retransmissions > 0);
        assert!(report.flows.values().all(|flow| flow.loss_packets > 0));
    }

    #[test]
    fn delayed_ack_timer_flushes_a_final_partial_batch() {
        let mut finite = scenario(0, 200);
        finite.ack_every = 8;
        finite.ack_delay_ms = 5;
        finite.flows.truncate(1);
        finite.flows[0].max_bytes = Some(1_000);
        let report = finite.simulate().unwrap();
        assert_eq!(report.flows[&1].goodput_bytes, 1_000);
        assert_eq!(report.flows[&1].bytes_sent, 1_000);
    }

    #[test]
    fn retransmissions_use_the_shared_loss_path_and_count_on_wire_bytes() {
        let mut finite = scenario(1_000_000, 500);
        finite.flows.truncate(1);
        finite.flows[0].max_bytes = Some(2_400);
        let report = finite.simulate().unwrap();
        let flow = &report.flows[&1];
        assert_eq!(flow.goodput_bytes, 0);
        assert!(flow.bytes_sent > 0);
        assert!(flow.loss_packets > 0);
        assert!(flow.retransmissions > 0);
    }

    #[test]
    fn finite_flows_do_not_overshoot_their_byte_limit() {
        let mut finite = scenario(0, 250);
        finite.flows.truncate(1);
        finite.flows[0].max_bytes = Some(2_501);
        let report = finite.simulate().unwrap();
        assert_eq!(report.flows[&1].goodput_bytes, 2_501);
        assert_eq!(report.flows[&1].bytes_sent, 2_501);
    }

    #[test]
    fn packet_threshold_loss_detection_is_per_flow_and_ordered() {
        let packets = HashMap::from([
            (
                10,
                Packet {
                    flow_id: 1,
                    data_id: 1,
                    packet_number: 1,
                    bytes: MSS,
                    sent_at_us: 0,
                    attempt: 0,
                },
            ),
            (
                11,
                Packet {
                    flow_id: 1,
                    data_id: 2,
                    packet_number: 2,
                    bytes: MSS,
                    sent_at_us: 0,
                    attempt: 0,
                },
            ),
            (
                12,
                Packet {
                    flow_id: 2,
                    data_id: 1,
                    packet_number: 1,
                    bytes: MSS,
                    sent_at_us: 0,
                    attempt: 0,
                },
            ),
        ]);
        assert_eq!(packet_threshold_losses(&packets, 1, 4), vec![10]);
        assert!(packet_threshold_losses(&packets, 1, 3).is_empty());
    }
}
