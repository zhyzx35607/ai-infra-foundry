use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Pipeline {
    pub name: String,
    pub duration: f64,
    pub seed: u64,
    pub max_events: usize,
    pub arrival: Arrival,
    pub stages: Vec<Stage>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Arrival {
    pub rate: f64,
    #[serde(default = "one")]
    pub burst_rate: f64,
    #[serde(default = "one")]
    pub burst_period: f64,
    #[serde(default)]
    pub burst_duration: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Stage {
    pub name: String,
    pub capacity: usize,
    pub service_rate: f64,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    #[default]
    Block,
    DropNewest,
    Shed,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize)]
pub struct StageMetrics {
    pub name: String,
    pub capacity: usize,
    pub offered: u64,
    pub completed: u64,
    pub dropped: u64,
    pub shed: u64,
    pub blocked: u64,
    pub max_queue: usize,
    pub mean_queue: f64,
    pub utilization: f64,
    pub loss_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub scenario: String,
    pub simulated_until: f64,
    pub events: usize,
    pub event_limit_reached: bool,
    pub bottleneck: Option<String>,
    pub stages: Vec<StageMetrics>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub scenarios: Vec<Report>,
    pub bottlenecks: HashMap<String, usize>,
}

#[derive(Debug)]
pub struct SimError(pub String);
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}

#[derive(Clone, Copy, Debug)]
struct Event {
    time: f64,
    seq: u64,
    kind: Kind,
}
#[derive(Clone, Copy, Debug)]
enum Kind {
    Source,
    Arrive(usize),
    Complete(usize),
}
impl PartialEq for Event {
    fn eq(&self, o: &Self) -> bool {
        self.time.to_bits() == o.time.to_bits() && self.seq == o.seq
    }
}
impl Eq for Event {}
impl PartialOrd for Event {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Event {
    fn cmp(&self, o: &Self) -> Ordering {
        o.time
            .total_cmp(&self.time)
            .then_with(|| o.seq.cmp(&self.seq))
    }
}
fn schedule(time: f64, kind: Kind, heap: &mut BinaryHeap<Event>, seq: &mut u64) {
    *seq += 1;
    heap.push(Event {
        time,
        seq: *seq,
        kind,
    });
}

#[derive(Default)]
struct Stats {
    offered: u64,
    completed: u64,
    dropped: u64,
    shed: u64,
    blocked: u64,
    max_q: usize,
    area: f64,
    busy: f64,
    last: f64,
}
struct Runtime {
    queue: VecDeque<f64>,
    busy: bool,
    blocked_jobs: VecDeque<usize>,
    stats: Stats,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0)
    }
    fn exp(&mut self, rate: f64) -> f64 {
        -self.unit().ln() / rate
    }
}

fn validate(p: &Pipeline) -> Result<Vec<Option<usize>>, SimError> {
    if p.name.is_empty() || !p.duration.is_finite() || p.duration <= 0.0 || p.max_events == 0 {
        return Err(SimError(
            "name, positive finite duration, and positive max_events are required".into(),
        ));
    }
    if !p.arrival.rate.is_finite()
        || p.arrival.rate <= 0.0
        || !p.arrival.burst_rate.is_finite()
        || p.arrival.burst_rate <= 0.0
        || !p.arrival.burst_period.is_finite()
        || p.arrival.burst_period <= 0.0
        || !p.arrival.burst_duration.is_finite()
        || p.arrival.burst_duration < 0.0
        || p.arrival.burst_duration > p.arrival.burst_period
    {
        return Err(SimError("invalid arrival or burst envelope".into()));
    }
    let mut ids = HashMap::new();
    for (i, s) in p.stages.iter().enumerate() {
        if s.name.is_empty()
            || ids.insert(s.name.as_str(), i).is_some()
            || s.capacity == 0
            || !s.service_rate.is_finite()
            || s.service_rate <= 0.0
        {
            return Err(SimError(format!("invalid or duplicate stage `{}`", s.name)));
        }
    }
    if p.stages.is_empty() {
        return Err(SimError("pipeline needs at least one stage".into()));
    }
    let next = p
        .stages
        .iter()
        .map(|s| {
            s.next
                .as_deref()
                .map(|n| {
                    ids.get(n).copied().ok_or_else(|| {
                        SimError(format!("stage `{}` points to unknown stage `{n}`", s.name))
                    })
                })
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut color = vec![0u8; p.stages.len()];
    fn visit(i: usize, next: &[Option<usize>], color: &mut [u8]) -> bool {
        if color[i] == 1 {
            return false;
        }
        if color[i] == 2 {
            return true;
        }
        color[i] = 1;
        if let Some(j) = next[i] {
            if !visit(j, next, color) {
                return false;
            }
        }
        color[i] = 2;
        true
    }
    for i in 0..next.len() {
        if !visit(i, &next, &mut color) {
            return Err(SimError("cyclic pipelines are not supported".into()));
        }
    }
    Ok(next)
}

pub fn simulate(p: &Pipeline) -> Result<Report, SimError> {
    let next = validate(p)?;
    let mut rng = Rng(p.seed.max(1));
    let mut events = BinaryHeap::new();
    let mut seq = 0u64;
    schedule(rng.exp(p.arrival.rate), Kind::Source, &mut events, &mut seq);
    let mut rt: Vec<Runtime> = (0..p.stages.len())
        .map(|_| Runtime {
            queue: VecDeque::new(),
            busy: false,
            blocked_jobs: VecDeque::new(),
            stats: Stats::default(),
        })
        .collect();
    let mut processed = 0usize;
    let mut now = 0.0;
    let mut limit = false;
    while let Some(ev) = events.pop() {
        if ev.time > p.duration {
            break;
        }
        if processed >= p.max_events {
            limit = true;
            break;
        }
        processed += 1;
        now = ev.time;
        match ev.kind {
            Kind::Source | Kind::Arrive(_) => {
                let (i, external) = match ev.kind {
                    Kind::Source => (0, true),
                    Kind::Arrive(j) => (j, false),
                    _ => unreachable!(),
                };
                if external {
                    let phase = now % p.arrival.burst_period;
                    let rate = if p.arrival.burst_duration > 0.0 && phase < p.arrival.burst_duration
                    {
                        p.arrival.burst_rate
                    } else {
                        p.arrival.rate
                    };
                    schedule(now + rng.exp(rate), Kind::Source, &mut events, &mut seq);
                }
                let st = &p.stages[i];
                let r = &mut rt[i];
                r.stats.offered += 1;
                let occupied = r.queue.len() + usize::from(r.busy);
                if occupied < st.capacity {
                    r.queue.push_back(now);
                    r.stats.max_q = r.stats.max_q.max(r.queue.len());
                    start_service(i, now, p, &mut rt, &mut events, &mut seq, &mut rng);
                } else {
                    match st.policy {
                        Policy::Block => {
                            r.stats.blocked += 1;
                            if !external {
                                rt[i - 1].blocked_jobs.push_back(i);
                            }
                        }
                        Policy::DropNewest => r.stats.dropped += 1,
                        Policy::Shed => r.stats.shed += 1,
                    }
                }
            }
            Kind::Complete(i) => {
                rt[i].busy = false;
                rt[i].stats.completed += 1;
                if let Some(j) = next[i] {
                    if rt[j].queue.len() + usize::from(rt[j].busy) < p.stages[j].capacity {
                        schedule(now, Kind::Arrive(j), &mut events, &mut seq);
                    } else if p.stages[j].policy == Policy::Block {
                        rt[i].stats.blocked += 1;
                        rt[i].blocked_jobs.push_back(j);
                    } else if p.stages[j].policy == Policy::DropNewest {
                        rt[j].stats.offered += 1;
                        rt[j].stats.dropped += 1;
                    } else {
                        rt[j].stats.offered += 1;
                        rt[j].stats.shed += 1;
                    }
                }
                if let Some(up) = rt[i].blocked_jobs.pop_front() {
                    schedule(now, Kind::Arrive(up), &mut events, &mut seq);
                }
                start_service(i, now, p, &mut rt, &mut events, &mut seq, &mut rng);
            }
        }
        for (idx, r) in rt.iter_mut().enumerate() {
            let dt = now - r.stats.last;
            r.stats.area += (r.queue.len() as f64) * dt;
            if r.busy {
                r.stats.busy += dt;
            }
            r.stats.last = now;
            r.stats.max_q = r.stats.max_q.max(r.queue.len());
            let _ = idx;
        }
    }
    let denominator = now.max(f64::EPSILON);
    let stages: Vec<_> = rt
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let total = r.stats.dropped + r.stats.shed;
            StageMetrics {
                name: p.stages[i].name.clone(),
                capacity: p.stages[i].capacity,
                offered: r.stats.offered,
                completed: r.stats.completed,
                dropped: r.stats.dropped,
                shed: r.stats.shed,
                blocked: r.stats.blocked,
                max_queue: r.stats.max_q,
                mean_queue: r.stats.area / denominator,
                utilization: (r.stats.busy / denominator).min(1.0),
                loss_rate: total as f64 / r.stats.offered.max(1) as f64,
            }
        })
        .collect();
    let bottleneck = stages
        .iter()
        .max_by(|a, b| {
            a.loss_rate
                .total_cmp(&b.loss_rate)
                .then_with(|| a.blocked.cmp(&b.blocked))
                .then_with(|| a.mean_queue.total_cmp(&b.mean_queue))
                .then_with(|| a.utilization.total_cmp(&b.utilization))
        })
        .filter(|s| s.loss_rate > 0.0 || s.blocked > 0 || s.utilization >= 0.85)
        .map(|s| s.name.clone());
    Ok(Report {
        scenario: p.name.clone(),
        simulated_until: now,
        events: processed,
        event_limit_reached: limit,
        bottleneck,
        stages,
    })
}

fn start_service(
    i: usize,
    now: f64,
    p: &Pipeline,
    rt: &mut [Runtime],
    events: &mut BinaryHeap<Event>,
    seq: &mut u64,
    rng: &mut Rng,
) {
    let r = &mut rt[i];
    if !r.busy && r.queue.pop_front().is_some() {
        r.busy = true;
        schedule(
            now + rng.exp(p.stages[i].service_rate),
            Kind::Complete(i),
            events,
            seq,
        );
    }
}

pub fn compare(pipelines: &[Pipeline]) -> Result<Comparison, SimError> {
    if pipelines.is_empty() {
        return Err(SimError("at least one scenario is required".into()));
    }
    let scenarios = pipelines
        .iter()
        .map(simulate)
        .collect::<Result<Vec<_>, _>>()?;
    let mut bottlenecks = HashMap::new();
    for r in &scenarios {
        if let Some(b) = &r.bottleneck {
            *bottlenecks.entry(b.clone()).or_insert(0) += 1;
        }
    }
    Ok(Comparison {
        scenarios,
        bottlenecks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Pipeline {
        Pipeline {
            name: "stable".into(),
            duration: 20.0,
            seed: 9,
            max_events: 10000,
            arrival: Arrival {
                rate: 2.0,
                burst_rate: 2.0,
                burst_period: 1.0,
                burst_duration: 0.0,
            },
            stages: vec![Stage {
                name: "worker".into(),
                capacity: 8,
                service_rate: 8.0,
                policy: Policy::Block,
                next: None,
            }],
        }
    }
    #[test]
    fn stable_is_bounded_and_repeatable() {
        let p = sample();
        let a = simulate(&p).unwrap();
        let b = simulate(&p).unwrap();
        assert!(a.stages[0].max_queue <= p.stages[0].capacity);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }
    #[test]
    fn rejects_cycles_and_caps_events() {
        let mut p = sample();
        p.stages[0].next = Some("worker".into());
        assert!(simulate(&p).unwrap_err().to_string().contains("cyclic"));
        let mut p = sample();
        p.max_events = 1;
        let r = simulate(&p).unwrap();
        assert!(r.event_limit_reached);
        assert_eq!(r.events, 1);
    }
    #[test]
    fn reports_overloaded_stage() {
        let mut p = sample();
        p.name = "overloaded".into();
        p.arrival.rate = 40.0;
        p.arrival.burst_rate = 40.0;
        p.stages[0].service_rate = 1.0;
        p.stages[0].capacity = 2;
        p.stages[0].policy = Policy::DropNewest;
        let r = simulate(&p).unwrap();
        assert_eq!(r.bottleneck.as_deref(), Some("worker"));
        assert!(r.stages[0].dropped > 0);
    }
}
