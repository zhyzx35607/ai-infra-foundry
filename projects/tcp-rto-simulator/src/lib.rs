//! Deterministic TCP retransmission timer and RTO workload simulation.
use serde::Deserialize;
use std::{cmp::Reverse, collections::BinaryHeap};

pub const MAX_SCENARIO_BYTES: usize = 1_048_576;
pub const MAX_FLOWS: usize = 256;
pub const MAX_SEGMENTS: usize = 4096;
pub const MAX_EVENTS: usize = 16_384;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub config: Config,
    pub flows: Vec<Flow>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "alpha_default")]
    pub alpha: f64,
    #[serde(default = "beta_default")]
    pub beta: f64,
    #[serde(default = "min_rto_default")]
    pub min_rto_ms: u64,
    #[serde(default = "max_rto_default")]
    pub max_rto_ms: u64,
    #[serde(default = "granularity_default")]
    pub granularity_ms: u64,
    #[serde(default = "end_default")]
    pub end_ms: u64,
}
fn end_default() -> u64 {
    120_000
}
fn alpha_default() -> f64 {
    0.125
}
fn beta_default() -> f64 {
    0.25
}
fn min_rto_default() -> u64 {
    200
}
fn max_rto_default() -> u64 {
    60_000
}
fn granularity_default() -> u64 {
    1
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub id: String,
    pub segments: Vec<Segment>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub send_ms: u64,
    pub ack_ms: Option<u64>,
    #[serde(default)]
    pub delayed_ack_ms: u64,
}
#[derive(Clone, Debug)]
pub struct FlowMetrics {
    pub id: String,
    pub transmissions: u64,
    pub timeouts: u64,
    pub spurious_timeouts: u64,
    pub srtt_ms: Option<f64>,
    pub rttvar_ms: Option<f64>,
    pub final_rto_ms: u64,
}
#[derive(Clone, Debug)]
pub struct Report {
    pub flows: Vec<FlowMetrics>,
    pub timeline: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimError(pub String);
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}

pub fn parse(input: &str) -> Result<Scenario, SimError> {
    if input.len() > MAX_SCENARIO_BYTES {
        return Err(SimError("scenario exceeds 1 MiB limit".into()));
    }
    let s: Scenario =
        serde_json::from_str(input).map_err(|e| SimError(format!("invalid scenario: {e}")))?;
    validate(&s)?;
    Ok(s)
}
fn validate(s: &Scenario) -> Result<(), SimError> {
    let c = &s.config;
    if !c.alpha.is_finite() || !(0.0..=1.0).contains(&c.alpha) || c.alpha == 0.0 {
        return Err(SimError("alpha must be in (0, 1]".into()));
    }
    if !c.beta.is_finite() || !(0.0..=1.0).contains(&c.beta) || c.beta == 0.0 {
        return Err(SimError("beta must be in (0, 1]".into()));
    }
    if c.min_rto_ms == 0 || c.min_rto_ms > c.max_rto_ms || c.granularity_ms == 0 || c.end_ms == 0 {
        return Err(SimError(
            "RTO bounds and timer granularity must be positive and ordered".into(),
        ));
    }
    if s.flows.is_empty() || s.flows.len() > MAX_FLOWS {
        return Err(SimError("flow count must be between 1 and 256".into()));
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut n = 0;
    for f in &s.flows {
        if f.id.is_empty() || f.id.len() > 64 || !ids.insert(&f.id) {
            return Err(SimError("flow ids must be unique and 1..64 bytes".into()));
        }
        if f.segments.is_empty() {
            return Err(SimError("each flow needs at least one segment".into()));
        }
        n += f.segments.len();
        for x in &f.segments {
            if x.ack_ms.is_some_and(|a| a < x.send_ms) {
                return Err(SimError("ack time cannot precede send time".into()));
            }
            if x.ack_ms.is_none() && x.delayed_ack_ms > 0 {
                return Err(SimError("delayed_ack_ms requires ack_ms".into()));
            }
        }
    }
    if n > MAX_SEGMENTS {
        return Err(SimError("segment count exceeds 4096".into()));
    }
    Ok(())
}
#[derive(Clone)]
struct SegState {
    flow: usize,
    idx: usize,
    sent: u64,
    transmissions: u64,
    timeouts: u64,
    spurious: u64,
    done: bool,
    pending_generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Send(usize),
    Ack(usize),
    Timeout(usize, u64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
    at: u64,
    order: u64,
    kind: Kind,
}
impl Ord for Event {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.at, self.order).cmp(&(o.at, o.order))
    }
}
impl PartialOrd for Event {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
pub fn simulate(s: &Scenario) -> Result<Report, SimError> {
    validate(s)?;
    let c = &s.config;
    let mut states = Vec::new();
    let mut q = BinaryHeap::new();
    let mut order = 0u64;
    for (fi, f) in s.flows.iter().enumerate() {
        for (si, x) in f.segments.iter().enumerate() {
            let id = states.len();
            states.push(SegState {
                flow: fi,
                idx: si,
                sent: x.send_ms,
                transmissions: 0,
                timeouts: 0,
                spurious: 0,
                done: false,
                pending_generation: 0,
            });
            q.push(Reverse(Event {
                at: x.send_ms,
                order,
                kind: Kind::Send(id),
            }));
            order += 1;
            if let Some(a) = x.ack_ms {
                q.push(Reverse(Event {
                    at: a.saturating_add(x.delayed_ack_ms),
                    order,
                    kind: Kind::Ack(id),
                }));
                order += 1;
            }
        }
    }
    if q.len() > MAX_EVENTS {
        return Err(SimError("event count exceeds 16384".into()));
    }
    let mut estimators: Vec<(Option<f64>, Option<f64>, u64)> =
        s.flows.iter().map(|_| (None, None, c.min_rto_ms)).collect();
    let mut timeline = Vec::new();
    let mut processed = 0usize;
    while let Some(Reverse(e)) = q.pop() {
        if e.at > c.end_ms {
            break;
        }
        processed += 1;
        if processed > MAX_EVENTS {
            return Err(SimError("event count exceeds 16384".into()));
        }
        let flow_index = match e.kind {
            Kind::Send(i) | Kind::Ack(i) | Kind::Timeout(i, _) => states[i].flow,
        };
        let (srtt, var, rto) = &mut estimators[flow_index];
        match e.kind {
            Kind::Send(i) => {
                let st = &mut states[i];
                st.transmissions += 1;
                st.pending_generation += 1;
                let gen = st.pending_generation;
                let deadline = round_timer(
                    e.at.saturating_add(*rto)
                        .max(e.at.saturating_add(c.granularity_ms)),
                    c.granularity_ms,
                );
                q.push(Reverse(Event {
                    at: deadline,
                    order,
                    kind: Kind::Timeout(i, gen),
                }));
                order += 1;
                timeline.push(format!(
                    "{}ms flow={} segment={} transmit attempt={} rto={}ms deadline={}ms",
                    e.at,
                    s.flows[st.flow].id,
                    st.idx + 1,
                    st.transmissions,
                    *rto,
                    deadline
                ));
            }
            Kind::Ack(i) => {
                let st = &mut states[i];
                if !st.done {
                    if st.timeouts > 0 {
                        st.spurious += 1;
                        timeline.push(format!(
                            "{}ms flow={} segment={} ACK after {} timeout(s): spurious timeout",
                            e.at,
                            s.flows[st.flow].id,
                            st.idx + 1,
                            st.timeouts
                        ));
                    } else {
                        let sample = e.at.saturating_sub(st.sent) as f64;
                        match (*srtt, *var) {
                            (Some(old), Some(v)) => {
                                *var = Some((1.0 - c.beta) * v + c.beta * (old - sample).abs());
                                *srtt = Some((1.0 - c.alpha) * old + c.alpha * sample);
                            }
                            _ => {
                                *srtt = Some(sample);
                                *var = Some(sample / 2.0);
                            }
                        }
                        let raw = srtt.unwrap() + 4.0 * var.unwrap();
                        *rto = round_timer(raw.ceil() as u64, c.granularity_ms)
                            .clamp(c.min_rto_ms, c.max_rto_ms);
                        timeline.push(format!(
                            "{}ms flow={} segment={} ACK sample={}ms srtt={:.1}ms rto={}ms",
                            e.at,
                            s.flows[st.flow].id,
                            st.idx + 1,
                            sample,
                            srtt.unwrap(),
                            *rto
                        ));
                    }
                    st.done = true;
                    st.pending_generation += 1;
                }
            }
            Kind::Timeout(i, g) => {
                let st = &mut states[i];
                if !st.done && st.pending_generation == g {
                    st.timeouts += 1;
                    *rto = rto.saturating_mul(2).min(c.max_rto_ms);
                    st.pending_generation += 1;
                    let next = round_timer(
                        e.at.saturating_add(*rto)
                            .max(e.at.saturating_add(c.granularity_ms)),
                        c.granularity_ms,
                    );
                    st.transmissions += 1;
                    st.pending_generation += 1;
                    let ng = st.pending_generation;
                    q.push(Reverse(Event {
                        at: next,
                        order,
                        kind: Kind::Timeout(i, ng),
                    }));
                    order += 1;
                    timeline.push(format!("{}ms flow={} segment={} timeout={} backoff_rto={}ms retransmit attempt={} next_deadline={}ms",e.at,s.flows[st.flow].id,st.idx+1,st.timeouts,*rto,st.transmissions,next));
                }
            }
        }
    }
    let flows = s
        .flows
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            let mut m = FlowMetrics {
                id: f.id.clone(),
                transmissions: 0,
                timeouts: 0,
                spurious_timeouts: 0,
                srtt_ms: estimators[fi].0,
                rttvar_ms: estimators[fi].1,
                final_rto_ms: estimators[fi].2,
            };
            for st in states.iter().filter(|x| x.flow == fi) {
                m.transmissions += st.transmissions;
                m.timeouts += st.timeouts;
                m.spurious_timeouts += st.spurious;
            }
            m
        })
        .collect();
    Ok(Report { flows, timeline })
}
fn round_timer(v: u64, g: u64) -> u64 {
    v.saturating_add(g - 1) / g * g
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_rtt_learns_without_timeout() {
        let s=parse(r#"{"config":{"min_rto_ms":20,"max_rto_ms":1000,"granularity_ms":1},"flows":[{"id":"f","segments":[{"send_ms":0,"ack_ms":10},{"send_ms":30,"ack_ms":40}]}]}"#).unwrap();
        let r = simulate(&s).unwrap();
        assert_eq!(r.flows[0].timeouts, 0);
        assert_eq!(r.flows[0].srtt_ms, Some(10.0));
    }
    #[test]
    fn loss_burst_backs_off_and_late_ack_is_spurious() {
        let s=parse(r#"{"config":{"min_rto_ms":10,"max_rto_ms":1000,"granularity_ms":1},"flows":[{"id":"f","segments":[{"send_ms":0,"ack_ms":65}]}]}"#).unwrap();
        let r = simulate(&s).unwrap();
        assert_eq!(r.flows[0].timeouts, 2);
        assert_eq!(r.flows[0].spurious_timeouts, 1);
        assert!(r.timeline.iter().any(|x| x.contains("backoff_rto=40ms")));
    }
    #[test]
    fn parser_rejects_unknown_or_oversized_scenarios() {
        assert!(parse(&" ".repeat(MAX_SCENARIO_BYTES + 1)).is_err());
        assert!(parse(r#"{"config":{},"flows":[],"extra":1}"#).is_err());
    }
}
