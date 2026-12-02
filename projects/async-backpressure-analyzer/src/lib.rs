use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Service {
    Constant { time: f64 },
    Uniform { min: f64, max: f64 },
    Exponential { mean: f64 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Arrivals {
    Periodic {
        interval: f64,
    },
    Bursts {
        interval: f64,
        burst_size: usize,
        burst_every: usize,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePolicy {
    Block,
    DropNewest,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stage {
    pub name: String,
    pub concurrency: usize,
    pub capacity: usize,
    pub policy: QueuePolicy,
    pub service: Service,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub duration: f64,
    pub arrivals: Arrivals,
    pub stages: Vec<Stage>,
}
#[derive(Clone, Debug, Serialize)]
pub struct StageMetrics {
    pub name: String,
    pub offered: u64,
    pub completed: u64,
    pub dropped: u64,
    pub blocked_time: f64,
    pub max_queue: usize,
    pub utilization: f64,
    pub unstable: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub seed: u64,
    pub duration: f64,
    pub offered: u64,
    pub completed: u64,
    pub throughput: f64,
    pub latency_p50: f64,
    pub latency_p95: f64,
    pub latency_p99: f64,
    pub bottleneck: Option<String>,
    pub stages: Vec<StageMetrics>,
}

#[derive(Clone, Copy)]
struct Event {
    time: f64,
    seq: u64,
    stage: usize,
    job: usize,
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
#[derive(Default)]
struct Mutable {
    offered: u64,
    completed: u64,
    dropped: u64,
    blocked: f64,
    maxq: usize,
    busy: usize,
    queue: Vec<usize>,
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        let mut x = self.0.max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }
}
fn service(s: &Service, r: &mut Rng) -> Result<f64, String> {
    let x = match *s {
        Service::Constant { time } => time,
        Service::Uniform { min, max } => min + (max - min) * r.next(),
        Service::Exponential { mean } => -mean * (1.0 - r.next()).ln(),
    };
    if !x.is_finite() || x <= 0.0 {
        Err("service times must be finite and positive".into())
    } else {
        Ok(x)
    }
}
pub fn simulate(w: &Workload) -> Result<Report, String> {
    if !w.duration.is_finite() || w.duration <= 0.0 || w.stages.is_empty() {
        return Err("duration must be positive and stages must be nonempty".into());
    }
    for s in &w.stages {
        if s.concurrency == 0 {
            return Err(format!("stage {} concurrency must be positive", s.name));
        } else if s.capacity == 0 {
            return Err(format!("stage {} capacity must be positive", s.name));
        }
    }
    let mut states: Vec<Mutable> = (0..w.stages.len()).map(|_| Mutable::default()).collect();
    let mut heap = BinaryHeap::new();
    let mut seq = 0u64;
    let mut rng = Rng(w.seed);
    let mut jobs = Vec::new();
    let mut t = 0.0;
    let mut n = 0usize;
    loop {
        if t >= w.duration {
            break;
        }
        let (at, count) = match w.arrivals {
            Arrivals::Periodic { interval } => (n as f64 * interval, 1),
            Arrivals::Bursts {
                interval,
                burst_size,
                burst_every,
            } => (
                n as f64 * interval,
                if burst_every > 0 && n.is_multiple_of(burst_every) {
                    burst_size
                } else {
                    1
                },
            ),
        };
        if at >= w.duration {
            break;
        }
        t = at;
        for _ in 0..count {
            let id = jobs.len();
            jobs.push((t, None));
            states[0].offered += 1;
            admit(0, id, t, w, &mut states, &mut heap, &mut seq, &mut rng)?;
        }
        n += 1;
        if n > 10_000_000 {
            return Err("arrival count exceeds safety limit".into());
        }
        while heap.peek().is_some_and(|e| e.time <= t) {
            let ev = heap.pop().unwrap();
            let st = ev.stage;
            states[st].busy = states[st].busy.saturating_sub(1);
            states[st].completed += 1;
            if st + 1 == w.stages.len() {
                jobs[ev.job].1 = Some(ev.time);
            } else {
                states[st + 1].offered += 1;
                admit(
                    st + 1,
                    ev.job,
                    ev.time,
                    w,
                    &mut states,
                    &mut heap,
                    &mut seq,
                    &mut rng,
                )?;
            }
            dispatch(st, ev.time, w, &mut states, &mut heap, &mut seq, &mut rng)?;
        }
    }
    let mut lat: Vec<f64> = jobs
        .iter()
        .filter_map(|(born, end)| end.map(|e| e - born))
        .collect();
    lat.sort_by(f64::total_cmp);
    let quant = |q: f64| {
        if lat.is_empty() {
            0.0
        } else {
            lat[((lat.len() - 1) as f64 * q).ceil() as usize]
        }
    };
    let stages: Vec<_> = states
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mean = w.stages[i].service_mean();
            let load = mean * s.offered as f64 / (w.duration * w.stages[i].concurrency as f64);
            StageMetrics {
                name: w.stages[i].name.clone(),
                offered: s.offered,
                completed: s.completed,
                dropped: s.dropped,
                blocked_time: s.blocked,
                max_queue: s.maxq,
                utilization: (load.min(1.0)),
                unstable: load > 1.0 && s.blocked > 0.0,
            }
        })
        .collect();
    let bottleneck = stages
        .iter()
        .max_by(|a, b| a.utilization.total_cmp(&b.utilization))
        .map(|s| s.name.clone());
    let completed = stages.last().map_or(0, |s| s.completed);
    Ok(Report {
        seed: w.seed,
        duration: w.duration,
        offered: stages.first().map_or(0, |s| s.offered),
        completed,
        throughput: completed as f64 / w.duration,
        latency_p50: quant(0.50),
        latency_p95: quant(0.95),
        latency_p99: quant(0.99),
        bottleneck,
        stages,
    })
}
impl Stage {
    fn service_mean(&self) -> f64 {
        match self.service {
            Service::Constant { time } => time,
            Service::Uniform { min, max } => (min + max) / 2.0,
            Service::Exponential { mean } => mean,
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn admit(
    i: usize,
    id: usize,
    at: f64,
    w: &Workload,
    ss: &mut [Mutable],
    h: &mut BinaryHeap<Event>,
    seq: &mut u64,
    r: &mut Rng,
) -> Result<(), String> {
    let s = &w.stages[i];
    if ss[i].busy < s.concurrency {
        start(i, id, at, w, ss, h, seq, r)
    } else if ss[i].queue.len() < s.capacity {
        ss[i].queue.push(id);
        ss[i].maxq = ss[i].maxq.max(ss[i].queue.len());
        Ok(())
    } else {
        match s.policy {
            QueuePolicy::DropNewest => {
                ss[i].dropped += 1;
                Ok(())
            }
            QueuePolicy::Block => {
                ss[i].blocked += 1.0;
                ss[i].queue.push(id);
                ss[i].maxq = ss[i].maxq.max(ss[i].queue.len());
                Ok(())
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn start(
    i: usize,
    id: usize,
    at: f64,
    w: &Workload,
    ss: &mut [Mutable],
    h: &mut BinaryHeap<Event>,
    seq: &mut u64,
    r: &mut Rng,
) -> Result<(), String> {
    let dur = service(&w.stages[i].service, r)?;
    ss[i].busy += 1;
    h.push(Event {
        time: at + dur,
        seq: *seq,
        stage: i,
        job: id,
    });
    *seq += 1;
    Ok(())
}
fn dispatch(
    i: usize,
    at: f64,
    w: &Workload,
    ss: &mut [Mutable],
    h: &mut BinaryHeap<Event>,
    seq: &mut u64,
    r: &mut Rng,
) -> Result<(), String> {
    if let Some(job) = ss[i].queue.first().copied() {
        ss[i].queue.remove(0);
        start(i, job, at, w, ss, h, seq, r)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sustained_load_identifies_the_capacity_limited_stage() {
        let workload = Workload {
            seed: 42,
            duration: 30.0,
            arrivals: Arrivals::Periodic { interval: 0.1 },
            stages: vec![
                Stage {
                    name: "fast".into(),
                    concurrency: 1,
                    capacity: 20,
                    policy: QueuePolicy::Block,
                    service: Service::Constant { time: 0.05 },
                },
                Stage {
                    name: "undersized".into(),
                    concurrency: 1,
                    capacity: 1,
                    policy: QueuePolicy::Block,
                    service: Service::Constant { time: 0.5 },
                },
            ],
        };
        let report = simulate(&workload).unwrap();
        assert_eq!(report.bottleneck.as_deref(), Some("undersized"));
        assert!(report.stages[1].unstable);
        assert!(report.stages[1].blocked_time > 0.0);
        assert!(report.stages[1].max_queue > 1);
    }
}
