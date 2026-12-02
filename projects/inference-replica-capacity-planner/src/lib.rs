use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkloadSpec {
    pub seed: u64,
    pub duration_seconds: u32,
    pub interval_seconds: u32,
    pub arrival_rate_per_second: f64,
    pub prompt_tokens: Distribution,
    pub output_tokens: Distribution,
    pub replicas: Vec<Replica>,
    pub constraints: Constraints,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Distribution {
    Fixed { value: u32 },
    Uniform { min: u32, max: u32 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Replica {
    pub id: String,
    pub failure_domain: String,
    pub requests_per_second: f64,
    pub prefill_tokens_per_second: f64,
    pub decode_tokens_per_second: f64,
    pub memory_gib: f64,
    pub fixed_memory_gib: f64,
    pub kv_gib_per_token: f64,
    pub latency_ms: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Constraints {
    pub max_utilization: f64,
    pub max_latency_ms: f64,
    pub max_prompt_tokens: u32,
    pub max_output_tokens: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceInterval {
    pub start_second: u32,
    pub demand_requests: u32,
    pub prompt_tokens: u64,
    pub output_tokens: u64,
    pub oversized_requests: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplicaPlan {
    pub replica_id: String,
    pub requests: u32,
    pub prompt_tokens: u64,
    pub output_tokens: u64,
    pub request_utilization: f64,
    pub prefill_utilization: f64,
    pub decode_utilization: f64,
    pub memory_gib: f64,
    pub estimated_latency_ms: f64,
    pub feasible: bool,
    pub explanation: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IntervalPlan {
    pub trace: TraceInterval,
    pub replicas: Vec<ReplicaPlan>,
    pub unmet_requests: u32,
    pub unmet_prompt_tokens: u64,
    pub unmet_output_tokens: u64,
    pub demand_conserved: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub failed_domain: Option<String>,
    pub intervals: Vec<IntervalPlan>,
    pub offered_requests: u64,
    pub served_requests: u64,
    pub unmet_requests: u64,
    pub saturated_replicas: Vec<String>,
    pub spare_requests_per_second: f64,
    pub feasible: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannerReport {
    pub trace: Vec<TraceInterval>,
    pub baseline: ScenarioReport,
    pub failures: Vec<ScenarioReport>,
}

impl WorkloadSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.duration_seconds == 0 || self.interval_seconds == 0 || self.replicas.is_empty() {
            return Err("duration, interval, and replica list must be non-empty".into());
        }
        if !self.arrival_rate_per_second.is_finite() || self.arrival_rate_per_second < 0.0 {
            return Err("arrival rate must be finite and non-negative".into());
        }
        if !(0.0..=1.0).contains(&self.constraints.max_utilization)
            || !self.constraints.max_latency_ms.is_finite()
            || self.constraints.max_latency_ms <= 0.0
            || self.constraints.max_prompt_tokens == 0
            || self.constraints.max_output_tokens == 0
        {
            return Err("invalid planner constraints".into());
        }
        validate_dist(&self.prompt_tokens)?;
        validate_dist(&self.output_tokens)?;
        let mut ids = BTreeSet::new();
        for r in &self.replicas {
            if r.id.is_empty() || r.failure_domain.is_empty() || !ids.insert(&r.id) {
                return Err(
                    "replica ids and failure domains must be non-empty and replica ids unique"
                        .into(),
                );
            }
            if [
                r.requests_per_second,
                r.prefill_tokens_per_second,
                r.decode_tokens_per_second,
                r.memory_gib,
                r.fixed_memory_gib,
                r.kv_gib_per_token,
                r.latency_ms,
            ]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0)
                || r.memory_gib == 0.0
                || r.requests_per_second == 0.0
                || r.prefill_tokens_per_second == 0.0
                || r.decode_tokens_per_second == 0.0
            {
                return Err(format!("replica {} has invalid capacity", r.id));
            }
        }
        Ok(())
    }
}
fn validate_dist(d: &Distribution) -> Result<(), String> {
    match d {
        Distribution::Fixed { value } if *value > 0 => Ok(()),
        Distribution::Uniform { min, max } if *min > 0 && max >= min => Ok(()),
        _ => Err("token distributions require positive, ordered bounds".into()),
    }
}
fn sample(d: &Distribution, rng: &mut Rng) -> u32 {
    match d {
        Distribution::Fixed { value } => *value,
        Distribution::Uniform { min, max } => {
            min + (rng.next() % (u64::from(max - min) + 1)) as u32
        }
    }
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}
pub fn generate_trace(s: &WorkloadSpec) -> Vec<TraceInterval> {
    let mut rng = Rng(s.seed);
    let mut out = Vec::new();
    let mut t = 0;
    while t < s.duration_seconds {
        let rate = s.arrival_rate_per_second * f64::from(s.interval_seconds);
        let base = rate.floor() as u32;
        let n = base + u32::from((rng.next() as f64 / u64::MAX as f64) < rate.fract());
        let mut p = 0;
        let mut o = 0;
        let mut oversized = 0;
        for _ in 0..n {
            let prompt = sample(&s.prompt_tokens, &mut rng);
            let output = sample(&s.output_tokens, &mut rng);
            p += u64::from(prompt);
            o += u64::from(output);
            if prompt > s.constraints.max_prompt_tokens || output > s.constraints.max_output_tokens
            {
                oversized += 1;
            }
        }
        out.push(TraceInterval {
            start_second: t,
            demand_requests: n,
            prompt_tokens: p,
            output_tokens: o,
            oversized_requests: oversized,
        });
        t = t.saturating_add(s.interval_seconds);
    }
    out
}
pub fn plan(s: &WorkloadSpec) -> Result<PlannerReport, String> {
    s.validate()?;
    let trace = generate_trace(s);
    let baseline = analyze(s, &trace, None);
    let domains: BTreeSet<_> = s
        .replicas
        .iter()
        .map(|r| r.failure_domain.clone())
        .collect();
    let failures = domains
        .into_iter()
        .map(|d| analyze(s, &trace, Some(&d)))
        .collect();
    Ok(PlannerReport {
        trace,
        baseline,
        failures,
    })
}
fn analyze(s: &WorkloadSpec, trace: &[TraceInterval], failed: Option<&str>) -> ScenarioReport {
    let active: Vec<_> = s
        .replicas
        .iter()
        .filter(|r| Some(r.failure_domain.as_str()) != failed)
        .collect();
    let mut intervals = Vec::new();
    let mut offered = 0u64;
    let mut served = 0u64;
    let mut unmet = 0u64;
    let mut saturated = BTreeSet::new();
    let mut spare = 0.0;
    for tr in trace {
        offered += u64::from(tr.demand_requests);
        let seconds = f64::from(s.interval_seconds);
        let mut states: BTreeMap<String, (f64, f64, f64, f64)> = active
            .iter()
            .map(|r| (r.id.clone(), (0.0, 0.0, 0.0, r.fixed_memory_gib)))
            .collect();
        let mut plans: Vec<ReplicaPlan> = active
            .iter()
            .map(|r| ReplicaPlan {
                replica_id: r.id.clone(),
                requests: 0,
                prompt_tokens: 0,
                output_tokens: 0,
                request_utilization: 0.0,
                prefill_utilization: 0.0,
                decode_utilization: 0.0,
                memory_gib: r.fixed_memory_gib,
                estimated_latency_ms: r.latency_ms,
                feasible: true,
                explanation: Vec::new(),
            })
            .collect();
        let (mut remr, mut remp, mut remo) =
            (tr.demand_requests, tr.prompt_tokens, tr.output_tokens);
        let (avgp, avgo) = if tr.demand_requests == 0 {
            (0.0, 0.0)
        } else {
            (
                tr.prompt_tokens as f64 / tr.demand_requests as f64,
                tr.output_tokens as f64 / tr.demand_requests as f64,
            )
        };
        while remr > tr.oversized_requests {
            let mut best: Option<(usize, f64)> = None;
            for (i, r) in active.iter().enumerate() {
                let st = states.get(&r.id).unwrap();
                let ru = (st.0 + 1.0 / seconds) / r.requests_per_second;
                let pu = (st.1 + avgp / seconds) / r.prefill_tokens_per_second;
                let du = (st.2 + avgo / seconds) / r.decode_tokens_per_second;
                let mem = st.3 + (avgp + avgo) * r.kv_gib_per_token;
                if ru > s.constraints.max_utilization
                    || pu > s.constraints.max_utilization
                    || du > s.constraints.max_utilization
                    || mem > r.memory_gib
                    || r.latency_ms > s.constraints.max_latency_ms
                {
                    continue;
                }
                let score = ru.max(pu).max(du) + r.latency_ms / s.constraints.max_latency_ms * 0.01;
                if best.is_none_or(|(_, v)| score < v) {
                    best = Some((i, score));
                }
            }
            if let Some((i, _)) = best {
                let r = active[i];
                let before = remr;
                let assigned_prompt = if before == 1 {
                    remp
                } else {
                    avgp.round() as u64
                };
                let assigned_output = if before == 1 {
                    remo
                } else {
                    avgo.round() as u64
                };
                let st = states.get_mut(&r.id).unwrap();
                st.0 += 1.0 / seconds;
                st.1 += assigned_prompt as f64 / seconds;
                st.2 += assigned_output as f64 / seconds;
                st.3 += (assigned_prompt + assigned_output) as f64 * r.kv_gib_per_token;
                let p = &mut plans[i];
                p.requests += 1;
                p.prompt_tokens += assigned_prompt;
                p.output_tokens += assigned_output;
                p.memory_gib = st.3;
                remr -= 1;
                remp = remp.saturating_sub(assigned_prompt);
                remo = remo.saturating_sub(assigned_output);
                served += 1;
            } else {
                break;
            }
        }
        if tr.oversized_requests > 0 {
            for p in &mut plans {
                p.explanation.push(format!(
                    "{} request(s) exceed configured token limits and are unservable",
                    tr.oversized_requests
                ));
            }
        }
        for (i, r) in active.iter().enumerate() {
            let st = states.get(&r.id).unwrap();
            let p = &mut plans[i];
            p.request_utilization = st.0 / r.requests_per_second;
            p.prefill_utilization = st.1 / r.prefill_tokens_per_second;
            p.decode_utilization = st.2 / r.decode_tokens_per_second;
            p.feasible = p.requests == 0
                || p.estimated_latency_ms <= s.constraints.max_latency_ms
                    && p.memory_gib <= r.memory_gib
                    && p.request_utilization <= s.constraints.max_utilization
                    && p.prefill_utilization <= s.constraints.max_utilization
                    && p.decode_utilization <= s.constraints.max_utilization;
            if p.requests > 0 && !p.feasible {
                p.explanation
                    .push("latency, utilization, or memory constraint exceeded".into())
            }
            if p.requests == 0 {
                p.explanation
                    .push("no feasible capacity for this interval".into())
            }
            if p.request_utilization >= s.constraints.max_utilization
                || p.prefill_utilization >= s.constraints.max_utilization
                || p.decode_utilization >= s.constraints.max_utilization
            {
                saturated.insert(r.id.clone());
            }
            spare += (r.requests_per_second * s.constraints.max_utilization - st.0).max(0.0);
        }
        unmet += u64::from(remr);
        let conserved = served + u64::from(remr) == offered;
        intervals.push(IntervalPlan {
            trace: tr.clone(),
            replicas: plans,
            unmet_requests: remr,
            unmet_prompt_tokens: remp,
            unmet_output_tokens: remo,
            demand_conserved: conserved,
        });
    }
    ScenarioReport {
        failed_domain: failed.map(str::to_owned),
        intervals,
        offered_requests: offered,
        served_requests: served,
        unmet_requests: unmet,
        saturated_replicas: saturated.into_iter().collect(),
        spare_requests_per_second: spare,
        feasible: unmet == 0,
    }
}
