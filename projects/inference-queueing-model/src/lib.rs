use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub workload: Workload,
    pub service: ServiceDistribution,
    pub workers: usize,
    /// Maximum requests in service plus waiting. `None` means unbounded admission.
    pub admission_limit: Option<usize>,
    pub deadline_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub arrivals: ArrivalProcess,
    pub requests: usize,
    pub seed: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArrivalProcess {
    Steady { rate_per_sec: f64 },
    Burst { rate_per_sec: f64, burst_rate_per_sec: f64, burst_start_ms: f64, burst_end_ms: f64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceDistribution {
    Fixed { service_ms: f64 },
    Uniform { min_ms: f64, max_ms: f64 },
    Exponential { mean_ms: f64 },
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.workload.requests == 0 || self.workers == 0 {
            return Err("requests and workers must be positive".into());
        }
        if self.admission_limit == Some(0) {
            return Err("admission_limit must be positive when set".into());
        }
        if self.deadline_ms.is_some_and(|d| !d.is_finite() || d <= 0.0) {
            return Err("deadline_ms must be finite and positive when set".into());
        }
        match self.workload.arrivals {
            ArrivalProcess::Steady { rate_per_sec } => valid_rate(rate_per_sec)?,
            ArrivalProcess::Burst { rate_per_sec, burst_rate_per_sec, burst_start_ms, burst_end_ms } => {
                valid_rate(rate_per_sec)?;
                valid_rate(burst_rate_per_sec)?;
                if !burst_start_ms.is_finite() || !burst_end_ms.is_finite() || burst_start_ms < 0.0 || burst_end_ms <= burst_start_ms {
                    return Err("burst interval must be finite, non-negative, and non-empty".into());
                }
            }
        }
        match self.service {
            ServiceDistribution::Fixed { service_ms } if service_ms.is_finite() && service_ms > 0.0 => {}
            ServiceDistribution::Uniform { min_ms, max_ms } if min_ms.is_finite() && max_ms.is_finite() && min_ms > 0.0 && max_ms >= min_ms => {}
            ServiceDistribution::Exponential { mean_ms } if mean_ms.is_finite() && mean_ms > 0.0 => {}
            _ => return Err("service parameters must be finite and positive (uniform max >= min)".into()),
        }
        Ok(())
    }
}

fn valid_rate(rate: f64) -> Result<(), String> {
    if rate.is_finite() && rate > 0.0 { Ok(()) } else { Err("arrival rates must be finite and positive".into()) }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request { pub id: usize, pub arrival_ms: f64 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestResult {
    pub id: usize,
    pub arrival_ms: f64,
    pub start_ms: Option<f64>,
    pub finish_ms: Option<f64>,
    pub rejected: bool,
    pub deadline_miss: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApproximationMetadata {
    pub engine: String,
    pub arrival_model: String,
    pub service_model: String,
    pub assumptions: Vec<String>,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub offered: usize,
    pub admitted: usize,
    pub completed: usize,
    pub rejected: usize,
    pub deadline_misses: usize,
    pub utilization: f64,
    pub average_queue_depth: f64,
    pub max_queue_depth: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub outcomes: Vec<RequestResult>,
    pub approximation: ApproximationMetadata,
}

#[derive(Clone, Copy, Debug)]
struct Arrival { time: f64, id: usize }
impl PartialEq for Arrival { fn eq(&self, o: &Self) -> bool { self.time == o.time && self.id == o.id } }
impl Eq for Arrival {}
impl PartialOrd for Arrival { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
impl Ord for Arrival { fn cmp(&self, o: &Self) -> Ordering { o.time.total_cmp(&self.time).then_with(|| o.id.cmp(&self.id)) } }

#[derive(Clone, Copy, Debug)]
struct Completion { time: f64, id: usize }
impl PartialEq for Completion { fn eq(&self, o: &Self) -> bool { self.time == o.time && self.id == o.id } }
impl Eq for Completion {}
impl PartialOrd for Completion { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
impl Ord for Completion { fn cmp(&self, o: &Self) -> Ordering { o.time.total_cmp(&self.time).then_with(|| o.id.cmp(&self.id)) } }

/// Generates Poisson arrivals by inverse exponential inter-arrival sampling.
pub fn generate_workload(w: &Workload) -> Result<Vec<Request>, String> {
    if w.requests == 0 { return Err("requests must be positive".into()); }
    let mut rng = Rng(w.seed);
    let mut out = Vec::with_capacity(w.requests);
    match w.arrivals {
        ArrivalProcess::Steady { rate_per_sec } => {
            valid_rate(rate_per_sec)?;
            let mut at = 0.0;
            for id in 0..w.requests {
                at += exponential_gap(&mut rng, rate_per_sec);
                out.push(Request { id, arrival_ms: at });
            }
        }
        ArrivalProcess::Burst { rate_per_sec, burst_rate_per_sec, burst_start_ms, burst_end_ms } => {
            valid_rate(rate_per_sec)?;
            valid_rate(burst_rate_per_sec)?;
            if !burst_start_ms.is_finite() || !burst_end_ms.is_finite() || burst_start_ms < 0.0 || burst_end_ms <= burst_start_ms {
                return Err("burst interval must be finite, non-negative, and non-empty".into());
            }
            // A non-homogeneous Poisson process is sampled by carrying the same exponential
            // hazard across each intensity boundary, rather than choosing a rate at an event.
            let mut at = 0.0;
            for id in 0..w.requests {
                let mut hazard = -rng.unit().ln();
                loop {
                    let in_burst = at >= burst_start_ms && at < burst_end_ms;
                    let rate = if in_burst { burst_rate_per_sec } else { rate_per_sec };
                    let boundary = if at < burst_start_ms { burst_start_ms } else if at < burst_end_ms { burst_end_ms } else { f64::INFINITY };
                    let available = (boundary - at) * rate / 1000.0;
                    if hazard < available || !available.is_finite() {
                        at += hazard * 1000.0 / rate;
                        break;
                    }
                    hazard -= available;
                    at = boundary;
                }
                out.push(Request { id, arrival_ms: at });
            }
        }
    }
    Ok(out)
}

fn exponential_gap(rng: &mut Rng, rate_per_sec: f64) -> f64 {
    -rng.unit().ln() * 1000.0 / rate_per_sec
}

pub fn simulate(s: &Scenario) -> Result<Metrics, String> {
    s.validate()?;
    let reqs = generate_workload(&s.workload)?;
    let mut arrivals: BinaryHeap<_> = reqs.iter().map(|r| Arrival { time: r.arrival_ms, id: r.id }).collect();
    let mut completions: BinaryHeap<Completion> = BinaryHeap::new();
    let mut waiting = std::collections::VecDeque::<usize>::new();
    let mut outcomes: Vec<_> = reqs.iter().map(|r| RequestResult { id: r.id, arrival_ms: r.arrival_ms, start_ms: None, finish_ms: None, rejected: false, deadline_miss: false }).collect();
    let mut busy_area = 0.0;
    let mut queue_area = 0.0;
    let mut last = 0.0;
    let mut busy = 0usize;
    let mut max_queue = 0usize;
    let mut admitted = 0usize;
    while !arrivals.is_empty() || !completions.is_empty() {
        let next_arrival = arrivals.peek().map_or(f64::INFINITY, |e| e.time);
        let next_completion = completions.peek().map_or(f64::INFINITY, |e| e.time);
        let now = next_arrival.min(next_completion);
        let dt = now - last;
        busy_area += busy as f64 * dt;
        queue_area += waiting.len() as f64 * dt;
        last = now;
        // Complete before admitting same-time arrivals; FCFS ties remain stable by id.
        while completions.peek().is_some_and(|e| e.time <= now) {
            let e = completions.pop().expect("peeked completion");
            busy -= 1;
            outcomes[e.id].finish_ms = Some(e.time);
            outcomes[e.id].deadline_miss = s.deadline_ms.is_some_and(|d| e.time - outcomes[e.id].arrival_ms > d);
            if let Some(id) = waiting.pop_front() { busy += 1; start(id, now, s, &mut rng_for(s.workload.seed, id), &mut completions, &mut outcomes); }
        }
        while arrivals.peek().is_some_and(|e| e.time <= now) {
            let e = arrivals.pop().expect("peeked arrival");
            let in_system = busy + waiting.len();
            if s.admission_limit.is_some_and(|limit| in_system >= limit) {
                outcomes[e.id].rejected = true;
            } else {
                admitted += 1;
                if busy < s.workers {
                    busy += 1;
                    start(e.id, now, s, &mut rng_for(s.workload.seed, e.id), &mut completions, &mut outcomes);
                } else { waiting.push_back(e.id); }
                max_queue = max_queue.max(waiting.len());
            }
        }
    }
    let end = last;
    let latencies: Vec<f64> = outcomes.iter().filter_map(|o| o.finish_ms.map(|f| f - o.arrival_ms)).collect();
    let completed = latencies.len();
    let rejected = outcomes.iter().filter(|o| o.rejected).count();
    let misses = outcomes.iter().filter(|o| o.deadline_miss).count();
    let utilization = if end > 0.0 { busy_area / (s.workers as f64 * end) } else { 0.0 };
    let avg_queue = if end > 0.0 { queue_area / end } else { 0.0 };
    let (arrival_model, burst) = match s.workload.arrivals { ArrivalProcess::Steady { .. } => ("poisson_steady", false), ArrivalProcess::Burst { .. } => ("piecewise_poisson", true) };
    let service_model = match s.service { ServiceDistribution::Fixed { .. } => "fixed", ServiceDistribution::Uniform { .. } => "uniform", ServiceDistribution::Exponential { .. } => "exponential" };
    Ok(Metrics { offered: outcomes.len(), admitted, completed, rejected, deadline_misses: misses, utilization, average_queue_depth: avg_queue, max_queue_depth: max_queue,
        p50_ms: percentile(&latencies, 0.50), p95_ms: percentile(&latencies, 0.95), p99_ms: percentile(&latencies, 0.99), outcomes,
        approximation: ApproximationMetadata { engine: "deterministic_discrete_event_v1".into(), arrival_model: arrival_model.into(), service_model: service_model.into(),
            assumptions: vec!["Single FCFS queue with work-conserving identical workers".into(), "Independent service draws from the configured distribution".into(), "Admission limit counts both running and waiting requests".into()],
            limitations: vec![if burst { "Piecewise-constant Poisson intensity is an approximation to real burst shapes; arrivals remain independent conditional on the configured rate." } else { "Poisson arrivals are assumed; correlated production traces are not represented." }.into(), "No batching, priorities, cancellations, retries, or time-varying worker capacity are modeled.".into(), "Percentiles describe this finite seeded sample, not a confidence interval or analytical guarantee.".into()] } })
}

fn start(id: usize, now: f64, s: &Scenario, rng: &mut Rng, completions: &mut BinaryHeap<Completion>, outcomes: &mut [RequestResult]) {
    outcomes[id].start_ms = Some(now);
    let service = match s.service { ServiceDistribution::Fixed { service_ms } => service_ms, ServiceDistribution::Uniform { min_ms, max_ms } => min_ms + rng.unit() * (max_ms - min_ms), ServiceDistribution::Exponential { mean_ms } => -rng.unit().ln() * mean_ms };
    completions.push(Completion { time: now + service, id });
}
fn percentile(xs: &[f64], q: f64) -> Option<f64> {
    if xs.is_empty() { return None; }
    let mut xs = xs.to_vec(); xs.sort_by(f64::total_cmp);
    Some(xs[((q * (xs.len() - 1) as f64).ceil() as usize).min(xs.len() - 1)])
}
fn rng_for(seed: u64, id: usize) -> Rng { Rng(seed ^ (id as u64).wrapping_mul(0x9e3779b97f4a7c15)) }
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15); let mut z = self.0; z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9); z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb); z ^ (z >> 31) }
    fn unit(&mut self) -> f64 { ((self.next() >> 11) as f64 + 0.5) / ((1u64 << 53) as f64) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(workers: usize, burst: bool) -> Scenario {
        Scenario { workload: Workload { arrivals: if burst { ArrivalProcess::Burst { rate_per_sec: 25.0, burst_rate_per_sec: 400.0, burst_start_ms: 100.0, burst_end_ms: 300.0 } } else { ArrivalProcess::Steady { rate_per_sec: 30.0 } }, requests: 500, seed: 77 }, service: ServiceDistribution::Exponential { mean_ms: 25.0 }, workers, admission_limit: None, deadline_ms: Some(100.0) }
    }
    #[test]
    fn seeded_runs_conserve_requests_and_are_repeatable() {
        let a = simulate(&scenario(2, true)).unwrap(); let b = simulate(&scenario(2, true)).unwrap();
        assert_eq!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap());
        assert_eq!(a.offered, a.completed + a.rejected);
        assert_eq!(a.admitted, a.completed);
    }
    #[test]
    fn added_workers_reduce_latency_and_burst_loads_queue() {
        let steady_one = simulate(&scenario(1, false)).unwrap(); let steady_four = simulate(&scenario(4, false)).unwrap();
        assert!(steady_four.p95_ms.unwrap() < steady_one.p95_ms.unwrap());
        let burst = simulate(&scenario(2, true)).unwrap();
        assert!(burst.max_queue_depth > 0);
        assert!(burst.p95_ms.unwrap() > steady_four.p95_ms.unwrap());
    }

    #[test]
    fn burst_generator_is_seeded_and_rejects_invalid_parameters() {
        let workload = scenario(1, true).workload;
        assert_eq!(serde_json::to_vec(&generate_workload(&workload).unwrap()).unwrap(), serde_json::to_vec(&generate_workload(&workload).unwrap()).unwrap());
        let invalid = Workload { arrivals: ArrivalProcess::Burst { rate_per_sec: 1.0, burst_rate_per_sec: 2.0, burst_start_ms: 20.0, burst_end_ms: 10.0 }, requests: 4, seed: 3 };
        assert!(generate_workload(&invalid).is_err());
    }
}
