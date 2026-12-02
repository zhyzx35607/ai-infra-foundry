//! Deterministic packet-level congestion-control simulation.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

pub const OUTPUT_VERSION: u32 = 1;
const MAX_EVENTS: usize = 2_000_000;
const MSS: u64 = 1200;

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
    pub bytes_sent: u64,
    pub goodput_bytes: u64,
    pub retransmissions: u64,
    pub loss_packets: u64,
    pub mean_rtt_ms: f64,
    pub cwnd_bytes: u64,
    pub throughput_mbps: f64,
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
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid scenario: {s}"),
            Self::EventLimit => write!(f, "event queue limit exceeded"),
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
    ack_pending: u32,
    sent: u64,
    good: u64,
    retrans: u64,
    losses: u64,
    rtt_sum: u64,
    rtt_samples: u64,
    cubic_epoch: u64,
    max_cwnd: f64,
}
#[derive(Clone)]
struct Packet {
    flow: u32,
    bytes: u64,
    sent_at: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Send,
    Ack(u64),
    Timeout(u64),
}

fn schedule(
    queue: &mut BinaryHeap<Reverse<(u64, u64, u32, KindKey)>>,
    time: u64,
    seq: &mut u64,
    flow: u32,
    kind: Kind,
) -> Result<(), SimError> {
    if queue.len() >= MAX_EVENTS {
        return Err(SimError::EventLimit);
    }
    let key = match kind {
        Kind::Send => KindKey::Send,
        Kind::Ack(id) => KindKey::Ack(id),
        Kind::Timeout(id) => KindKey::Timeout(id),
    };
    queue.push(Reverse((time, *seq, flow, key)));
    *seq += 1;
    Ok(())
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum KindKey {
    Send,
    Ack(u64),
    Timeout(u64),
}

impl Scenario {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.duration_ms == 0
            || self.bandwidth_mbps <= 0.0
            || !self.bandwidth_mbps.is_finite()
            || self.base_rtt_ms == 0
        {
            return Err(SimError::Invalid(
                "duration, bandwidth, and RTT must be positive".into(),
            ));
        }
        if self.loss_ppm > 1_000_000 || self.ack_every == 0 {
            return Err(SimError::Invalid(
                "loss_ppm must be <= 1000000 and ack_every must be positive".into(),
            ));
        }
        if self.flows.is_empty() {
            return Err(SimError::Invalid("at least one flow is required".into()));
        }
        let mut ids = std::collections::BTreeSet::new();
        if self.flows.iter().any(|f| f.id == 0 || !ids.insert(f.id)) {
            return Err(SimError::Invalid(
                "flow ids must be unique and nonzero".into(),
            ));
        }
        Ok(())
    }

    pub fn simulate(&self) -> Result<Report, SimError> {
        self.validate()?;
        let mut flows: BTreeMap<u32, Flow> = self
            .flows
            .iter()
            .map(|spec| {
                (
                    spec.id,
                    Flow {
                        spec: spec.clone(),
                        cwnd: 10.0 * MSS as f64,
                        ssthresh: f64::INFINITY,
                        inflight: 0,
                        ack_pending: 0,
                        sent: 0,
                        good: 0,
                        retrans: 0,
                        losses: 0,
                        rtt_sum: 0,
                        rtt_samples: 0,
                        cubic_epoch: 0,
                        max_cwnd: 10.0 * MSS as f64,
                    },
                )
            })
            .collect();
        let mut queue = BinaryHeap::new();
        let mut seq = 0;
        let mut packets: HashMap<u64, Packet> = HashMap::new();
        let mut next_packet = 1u64;
        let mut rng = self.seed;
        let mut link_free = 0u64;
        let mut queue_depth = 0u32;
        let mut pending_acks: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
        for flow in self.flows.iter() {
            schedule(&mut queue, flow.start_ms, &mut seq, flow.id, Kind::Send)?;
        }
        while let Some(Reverse((at, _, flow_id, key))) = queue.pop() {
            if at > self.duration_ms {
                break;
            }
            let kind = match key {
                KindKey::Send => Kind::Send,
                KindKey::Ack(id) => Kind::Ack(id),
                KindKey::Timeout(id) => Kind::Timeout(id),
            };
            match kind {
                Kind::Send => {
                    let f = flows.get_mut(&flow_id).expect("known flow");
                    if f.spec.max_bytes.is_some_and(|limit| f.sent >= limit) {
                        continue;
                    }
                    if f.inflight.saturating_add(MSS) as f64 > f.cwnd {
                        schedule(
                            &mut queue,
                            at.saturating_add(1),
                            &mut seq,
                            flow_id,
                            Kind::Send,
                        )?;
                        continue;
                    }
                    let pacing = ((self.base_rtt_ms as f64 * MSS as f64 / f.cwnd).max(1.0)) as u64;
                    let serialization =
                        ((MSS as f64 * 8.0 / (self.bandwidth_mbps * 1000.0)).ceil() as u64).max(1);
                    let start = at.max(link_free);
                    let finish = start.saturating_add(serialization);
                    link_free = finish;
                    let arrival = finish.saturating_add(self.base_rtt_ms / 2).saturating_add(
                        if self.jitter_ms == 0 {
                            0
                        } else {
                            next_random(&mut rng) % (self.jitter_ms + 1)
                        },
                    );
                    let dropped = queue_depth >= self.queue_packets
                        || next_random(&mut rng) % 1_000_000 < u64::from(self.loss_ppm);
                    let id = next_packet;
                    next_packet += 1;
                    f.sent = f.sent.saturating_add(MSS);
                    f.inflight = f.inflight.saturating_add(MSS);
                    if !dropped {
                        queue_depth = queue_depth.saturating_add(1);
                        packets.insert(
                            id,
                            Packet {
                                flow: flow_id,
                                bytes: MSS,
                                sent_at: at,
                            },
                        );
                        f.ack_pending += 1;
                        pending_acks.entry(flow_id).or_default().push(id);
                        if f.ack_pending >= self.ack_every {
                            f.ack_pending = 0;
                            for acknowledged in pending_acks.remove(&flow_id).unwrap_or_default() {
                                schedule(
                                    &mut queue,
                                    arrival
                                        .saturating_add(self.base_rtt_ms / 2)
                                        .saturating_add(self.ack_delay_ms),
                                    &mut seq,
                                    flow_id,
                                    Kind::Ack(acknowledged),
                                )?;
                            }
                        }
                    } else {
                        f.losses += 1;
                        congestion_loss(f, at);
                    }
                    schedule(
                        &mut queue,
                        at.saturating_add(pacing),
                        &mut seq,
                        flow_id,
                        Kind::Send,
                    )?;
                    if dropped {
                        packets.insert(
                            id,
                            Packet {
                                flow: flow_id,
                                bytes: MSS,
                                sent_at: at,
                            },
                        );
                        schedule(
                            &mut queue,
                            at.saturating_add(self.base_rtt_ms.saturating_mul(2).max(100)),
                            &mut seq,
                            flow_id,
                            Kind::Timeout(id),
                        )?;
                    }
                }
                Kind::Ack(id) => {
                    if let Some(packet) = packets.remove(&id) {
                        queue_depth = queue_depth.saturating_sub(1);
                        let f = flows.get_mut(&packet.flow).expect("known packet flow");
                        f.inflight = f.inflight.saturating_sub(packet.bytes);
                        f.good = f.good.saturating_add(packet.bytes);
                        let rtt = at.saturating_sub(packet.sent_at);
                        f.rtt_sum = f.rtt_sum.saturating_add(rtt);
                        f.rtt_samples += 1;
                        if f.cwnd < f.ssthresh {
                            f.cwnd += packet.bytes as f64;
                        } else if f.spec.policy == Policy::Reno {
                            f.cwnd += MSS as f64 * packet.bytes as f64 / f.cwnd;
                        } else {
                            f.cubic_epoch = f.cubic_epoch.saturating_add(1);
                            let elapsed = f.cubic_epoch as f64 / 1000.0;
                            let target = f.max_cwnd + 0.4 * (elapsed - 0.7).powi(3) * 1000.0;
                            f.cwnd += (target.max(f.cwnd) - f.cwnd)
                                .min(packet.bytes as f64 * packet.bytes as f64 / f.cwnd);
                        }
                        f.max_cwnd = f.max_cwnd.max(f.cwnd);
                    }
                }
                Kind::Timeout(id) => {
                    if let Some(packet) = packets.remove(&id) {
                        let f = flows.get_mut(&packet.flow).expect("known packet flow");
                        f.inflight = f.inflight.saturating_sub(packet.bytes);
                        f.losses += 1;
                        congestion_loss(f, at);
                        if f.spec.max_bytes.is_none_or(|limit| f.sent < limit) {
                            f.inflight += packet.bytes;
                            f.sent += packet.bytes;
                            f.retrans += 1;
                            let retrans_id = next_packet;
                            next_packet += 1;
                            packets.insert(
                                retrans_id,
                                Packet {
                                    flow: packet.flow,
                                    bytes: packet.bytes,
                                    sent_at: at,
                                },
                            );
                            queue_depth = queue_depth.saturating_add(1);
                            schedule(
                                &mut queue,
                                at.saturating_add(self.base_rtt_ms)
                                    .saturating_add(self.ack_delay_ms),
                                &mut seq,
                                packet.flow,
                                Kind::Ack(retrans_id),
                            )?;
                            let pacing =
                                ((self.base_rtt_ms as f64 * MSS as f64 / f.cwnd).max(1.0)) as u64;
                            schedule(
                                &mut queue,
                                at.saturating_add(pacing),
                                &mut seq,
                                packet.flow,
                                Kind::Send,
                            )?;
                        }
                    }
                }
            }
        }
        let total_good: u64 = flows.values().map(|f| f.good).sum();
        let elapsed = self.duration_ms.max(1);
        let rates: Vec<f64> = flows
            .values()
            .map(|f| f.good as f64 / elapsed as f64)
            .collect();
        let sum: f64 = rates.iter().sum();
        let squares: f64 = rates.iter().map(|r| r * r).sum();
        let fairness = if squares == 0.0 {
            1.0
        } else {
            sum * sum / (rates.len() as f64 * squares)
        };
        let total_rtt: u64 = flows.values().map(|f| f.rtt_sum).sum();
        let samples: u64 = flows.values().map(|f| f.rtt_samples).sum();
        let metrics: BTreeMap<u32, FlowMetrics> = flows
            .into_iter()
            .map(|(id, f)| {
                let mean = if f.rtt_samples == 0 {
                    0.0
                } else {
                    f.rtt_sum as f64 / f.rtt_samples as f64
                };
                (
                    id,
                    FlowMetrics {
                        policy: f.spec.policy,
                        bytes_sent: f.sent,
                        goodput_bytes: f.good,
                        retransmissions: f.retrans,
                        loss_packets: f.losses,
                        mean_rtt_ms: mean,
                        cwnd_bytes: f.cwnd as u64,
                        throughput_mbps: f.good as f64 * 8.0 / (elapsed as f64 * 1000.0),
                    },
                )
            })
            .collect();
        Ok(Report {
            schema_version: OUTPUT_VERSION,
            seed: self.seed,
            elapsed_ms: elapsed,
            throughput_mbps: total_good as f64 * 8.0 / (elapsed as f64 * 1000.0),
            goodput_mbps: total_good as f64 * 8.0 / (elapsed as f64 * 1000.0),
            mean_rtt_ms: if samples == 0 {
                0.0
            } else {
                total_rtt as f64 / samples as f64
            },
            retransmissions: metrics.values().map(|m| m.retransmissions).sum(),
            jain_fairness: fairness,
            flows: metrics,
        })
    }
}

fn congestion_loss(flow: &mut Flow, now: u64) {
    flow.ssthresh = (flow.cwnd * 0.7).max(2.0 * MSS as f64);
    flow.cwnd = flow.ssthresh;
    flow.cubic_epoch = now;
}
fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_seed_is_reproducible_and_reports_both_policies() {
        let scenario = Scenario {
            seed: 7,
            duration_ms: 300,
            bandwidth_mbps: 20.0,
            base_rtt_ms: 40,
            jitter_ms: 4,
            loss_ppm: 1000,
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
        };
        let one = scenario.simulate().unwrap();
        let two = scenario.simulate().unwrap();
        assert_eq!(
            serde_json::to_vec(&one).unwrap(),
            serde_json::to_vec(&two).unwrap()
        );
        assert_eq!(one.flows.len(), 2);
        assert!(one.jain_fairness > 0.0 && one.jain_fairness <= 1.0);
    }
}
