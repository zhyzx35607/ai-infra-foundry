use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

const MAX_TRACE_REQUESTS: u64 = 1_000_000;
const MAX_TRACE_INTERVALS: u64 = 100_000;
const MAX_CANDIDATE_EVALUATIONS: u128 = 50_000_000;
const MAX_REPLICA_PLAN_ROWS: u128 = 100_000;
const MICROS_PER_SECOND: f64 = 1_000_000.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Distribution {
    Fixed { value: u32 },
    Uniform { min: u32, max: u32 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replica {
    pub id: String,
    pub failure_domain: String,
    pub requests_per_second: f64,
    pub prefill_tokens_per_second: f64,
    pub decode_tokens_per_second: f64,
    pub memory_gib: f64,
    pub fixed_memory_gib: f64,
    pub kv_gib_per_token: f64,
    /// Base service latency before prompt prefill and output decode time.
    pub latency_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    pub max_utilization: f64,
    pub max_latency_ms: f64,
    pub max_prompt_tokens: u32,
    pub max_output_tokens: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceInterval {
    pub start_second: u32,
    /// The last interval may be shorter than the configured interval width.
    pub duration_seconds: u32,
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
    /// Peak fixed plus live KV memory during this interval.
    pub memory_gib: f64,
    /// Maximum estimated service latency among requests assigned in this interval.
    pub estimated_latency_ms: f64,
    pub spare_requests_per_second: f64,
    pub spare_prefill_tokens_per_second: f64,
    pub spare_decode_tokens_per_second: f64,
    pub memory_headroom_gib: f64,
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
    pub token_demand_conserved: bool,
    /// Distinct reasons that prevented requests from being placed.
    pub unmet_reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub failed_domain: Option<String>,
    pub lost_replicas: Vec<String>,
    pub intervals: Vec<IntervalPlan>,
    pub offered_requests: u64,
    pub served_requests: u64,
    pub unmet_requests: u64,
    pub offered_prompt_tokens: u64,
    pub served_prompt_tokens: u64,
    pub unmet_prompt_tokens: u64,
    pub offered_output_tokens: u64,
    pub served_output_tokens: u64,
    pub unmet_output_tokens: u64,
    pub demand_conserved: bool,
    pub token_demand_conserved: bool,
    pub saturated_replicas: Vec<String>,
    /// Minimum aggregate headroom across intervals, reported independently by dimension.
    pub spare_requests_per_second: f64,
    pub spare_prefill_tokens_per_second: f64,
    pub spare_decode_tokens_per_second: f64,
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

        let interval_count = self.duration_seconds.div_ceil(self.interval_seconds);
        if u64::from(interval_count) > MAX_TRACE_INTERVALS {
            return Err(format!("trace exceeds {MAX_TRACE_INTERVALS} intervals"));
        }
        let mut request_bound = 0.0;
        let mut start = 0;
        while start < self.duration_seconds {
            let seconds = self.interval_seconds.min(self.duration_seconds - start);
            let expected = self.arrival_rate_per_second * f64::from(seconds);
            if !expected.is_finite() {
                return Err("arrival rate and duration produce a non-finite request count".into());
            }
            request_bound += expected.ceil();
            if request_bound > MAX_TRACE_REQUESTS as f64 {
                return Err(format!("trace exceeds {MAX_TRACE_REQUESTS} requests"));
            }
            start += seconds;
        }

        let mut ids = BTreeSet::new();
        let mut domain_sizes = BTreeMap::<&str, u128>::new();
        for replica in &self.replicas {
            if replica.id.is_empty()
                || replica.failure_domain.is_empty()
                || !ids.insert(&replica.id)
            {
                return Err(
                    "replica ids and failure domains must be non-empty and replica ids unique"
                        .into(),
                );
            }
            if [
                replica.requests_per_second,
                replica.prefill_tokens_per_second,
                replica.decode_tokens_per_second,
                replica.memory_gib,
                replica.fixed_memory_gib,
                replica.kv_gib_per_token,
                replica.latency_ms,
            ]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
            {
                return Err(format!("replica {} has invalid capacity", replica.id));
            }
            *domain_sizes.entry(&replica.failure_domain).or_default() += 1;
        }
        let replica_count = self.replicas.len() as u128;
        let scenario_replica_count = replica_count.saturating_add(
            domain_sizes
                .values()
                .map(|domain_size| replica_count.saturating_sub(*domain_size))
                .fold(0_u128, u128::saturating_add),
        );
        let plan_rows = u128::from(interval_count).saturating_mul(scenario_replica_count);
        if plan_rows > MAX_REPLICA_PLAN_ROWS {
            return Err(format!(
                "baseline and failure reports exceed {MAX_REPLICA_PLAN_ROWS} replica plans"
            ));
        }
        let candidate_bound = (request_bound as u128).saturating_mul(scenario_replica_count);
        if candidate_bound > MAX_CANDIDATE_EVALUATIONS {
            return Err(format!(
                "trace and failure scenarios exceed {MAX_CANDIDATE_EVALUATIONS} placement checks"
            ));
        }
        Ok(())
    }
}

fn validate_dist(distribution: &Distribution) -> Result<(), String> {
    match distribution {
        Distribution::Fixed { value } if *value > 0 => Ok(()),
        Distribution::Uniform { min, max } if *min > 0 && max >= min => Ok(()),
        _ => Err("token distributions require positive, ordered bounds".into()),
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }

    fn unit_f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn inclusive(&mut self, min: u32, max: u32) -> u32 {
        let width = u64::from(max) - u64::from(min) + 1;
        let threshold = width.wrapping_neg() % width;
        loop {
            let value = self.next();
            if value >= threshold {
                return min + (value % width) as u32;
            }
        }
    }
}

fn sample(distribution: &Distribution, rng: &mut Rng) -> u32 {
    match distribution {
        Distribution::Fixed { value } => *value,
        Distribution::Uniform { min, max } => rng.inclusive(*min, *max),
    }
}

#[derive(Clone, Copy)]
struct TraceRequest {
    arrival_micros: u64,
    prompt_tokens: u32,
    output_tokens: u32,
    oversized: bool,
}

struct GeneratedInterval {
    summary: TraceInterval,
    requests: Vec<TraceRequest>,
}

fn build_trace(spec: &WorkloadSpec) -> Vec<GeneratedInterval> {
    let mut rng = Rng(spec.seed);
    let mut intervals = Vec::new();
    let mut start = 0;
    while start < spec.duration_seconds {
        let duration = spec.interval_seconds.min(spec.duration_seconds - start);
        let expected = spec.arrival_rate_per_second * f64::from(duration);
        let floor = expected.floor() as u32;
        let count = floor + u32::from(rng.unit_f64() < expected.fract());
        let mut requests = Vec::with_capacity(count as usize);
        let mut prompt_total = 0_u64;
        let mut output_total = 0_u64;
        let mut oversized = 0_u32;
        for index in 0..count {
            let prompt = sample(&spec.prompt_tokens, &mut rng);
            let output = sample(&spec.output_tokens, &mut rng);
            let arrival_offset = ((f64::from(index) + 0.5) * f64::from(duration) / f64::from(count)
                * MICROS_PER_SECOND) as u64;
            let is_oversized = prompt > spec.constraints.max_prompt_tokens
                || output > spec.constraints.max_output_tokens;
            prompt_total += u64::from(prompt);
            output_total += u64::from(output);
            oversized += u32::from(is_oversized);
            requests.push(TraceRequest {
                arrival_micros: u64::from(start) * 1_000_000 + arrival_offset,
                prompt_tokens: prompt,
                output_tokens: output,
                oversized: is_oversized,
            });
        }
        intervals.push(GeneratedInterval {
            summary: TraceInterval {
                start_second: start,
                duration_seconds: duration,
                demand_requests: count,
                prompt_tokens: prompt_total,
                output_tokens: output_total,
                oversized_requests: oversized,
            },
            requests,
        });
        start += duration;
    }
    intervals
}

pub fn generate_trace(spec: &WorkloadSpec) -> Result<Vec<TraceInterval>, String> {
    spec.validate()?;
    Ok(build_trace(spec)
        .into_iter()
        .map(|interval| interval.summary)
        .collect())
}

pub fn plan(spec: &WorkloadSpec) -> Result<PlannerReport, String> {
    spec.validate()?;
    let generated = build_trace(spec);
    let trace = generated
        .iter()
        .map(|interval| interval.summary.clone())
        .collect();
    let baseline = analyze(spec, &generated, None);
    let domains: BTreeSet<_> = spec
        .replicas
        .iter()
        .map(|replica| replica.failure_domain.clone())
        .collect();
    let failures = domains
        .into_iter()
        .map(|domain| analyze(spec, &generated, Some(&domain)))
        .collect();
    Ok(PlannerReport {
        trace,
        baseline,
        failures,
    })
}

#[derive(Default)]
struct ReplicaLoad {
    requests: u32,
    prompt_tokens: u64,
    output_tokens: u64,
    estimated_latency_ms: f64,
    rejection_counts: BTreeMap<&'static str, u32>,
}

struct MemoryState {
    reservations: BinaryHeap<Reverse<(u64, u64, u64)>>,
    fixed_gib: f64,
    current_gib: f64,
    peak_gib: f64,
}

impl MemoryState {
    fn new(fixed_memory_gib: f64) -> Self {
        Self {
            reservations: BinaryHeap::new(),
            fixed_gib: fixed_memory_gib,
            current_gib: fixed_memory_gib,
            peak_gib: fixed_memory_gib,
        }
    }

    fn begin_interval(&mut self, at_micros: u64) {
        self.expire(at_micros);
        self.peak_gib = self.current_gib;
    }

    fn expire(&mut self, at_micros: u64) {
        while self
            .reservations
            .peek()
            .is_some_and(|Reverse((end, _, _))| *end <= at_micros)
        {
            let Reverse((_, _, memory_bits)) = self.reservations.pop().expect("peeked item exists");
            self.current_gib = (self.current_gib - f64::from_bits(memory_bits)).max(self.fixed_gib);
        }
    }

    fn reserve(&mut self, end_micros: u64, sequence: u64, memory_gib: f64) {
        self.current_gib += memory_gib;
        self.peak_gib = self.peak_gib.max(self.current_gib);
        self.reservations
            .push(Reverse((end_micros, sequence, memory_gib.to_bits())));
    }
}

struct Candidate {
    index: usize,
    dominant_utilization: f64,
    latency_ms: f64,
    memory_utilization: f64,
    request_memory_gib: f64,
}

fn utilization(load_per_second: f64, capacity_per_second: f64) -> f64 {
    if load_per_second == 0.0 {
        0.0
    } else if capacity_per_second == 0.0 {
        f64::INFINITY
    } else {
        load_per_second / capacity_per_second
    }
}

fn exceeds(value: f64, limit: f64) -> bool {
    if value <= limit {
        return false;
    }
    if !value.is_finite() {
        return true;
    }
    value - limit > 8.0 * f64::EPSILON * value.abs().max(limit.abs()).max(1.0)
}

fn headroom(capacity: f64, used: f64) -> f64 {
    let remaining = (capacity - used).max(0.0);
    if remaining <= 8.0 * f64::EPSILON * capacity.abs().max(used.abs()).max(1.0) {
        0.0
    } else {
        remaining
    }
}

fn service_latency_ms(replica: &Replica, prompt_tokens: u32, output_tokens: u32) -> f64 {
    if (prompt_tokens > 0 && replica.prefill_tokens_per_second == 0.0)
        || (output_tokens > 0 && replica.decode_tokens_per_second == 0.0)
    {
        return f64::INFINITY;
    }
    replica.latency_ms
        + f64::from(prompt_tokens) / replica.prefill_tokens_per_second * 1_000.0
        + f64::from(output_tokens) / replica.decode_tokens_per_second * 1_000.0
}

fn candidate_rejections(
    spec: &WorkloadSpec,
    replica: &Replica,
    load: &ReplicaLoad,
    memory: &MemoryState,
    request: TraceRequest,
    interval_seconds: f64,
) -> (Vec<&'static str>, f64, f64, f64, f64) {
    let request_util = utilization(
        (f64::from(load.requests) + 1.0) / interval_seconds,
        replica.requests_per_second,
    );
    let prefill_util = utilization(
        (load.prompt_tokens + u64::from(request.prompt_tokens)) as f64 / interval_seconds,
        replica.prefill_tokens_per_second,
    );
    let decode_util = utilization(
        (load.output_tokens + u64::from(request.output_tokens)) as f64 / interval_seconds,
        replica.decode_tokens_per_second,
    );
    let request_memory = (f64::from(request.prompt_tokens) + f64::from(request.output_tokens))
        * replica.kv_gib_per_token;
    let projected_memory = memory.current_gib + request_memory;
    let latency = service_latency_ms(replica, request.prompt_tokens, request.output_tokens);
    let mut reasons = Vec::new();
    if exceeds(request_util, spec.constraints.max_utilization) {
        reasons.push("request throughput utilization");
    }
    if exceeds(prefill_util, spec.constraints.max_utilization) {
        reasons.push("prefill throughput utilization");
    }
    if exceeds(decode_util, spec.constraints.max_utilization) {
        reasons.push("decode throughput utilization");
    }
    if exceeds(projected_memory, replica.memory_gib) {
        reasons.push("KV memory capacity");
    }
    if exceeds(latency, spec.constraints.max_latency_ms) {
        reasons.push("latency budget");
    }
    (
        reasons,
        request_util.max(prefill_util).max(decode_util),
        latency,
        if replica.memory_gib == 0.0 {
            0.0
        } else {
            projected_memory / replica.memory_gib
        },
        request_memory,
    )
}

fn analyze(
    spec: &WorkloadSpec,
    trace: &[GeneratedInterval],
    failed: Option<&str>,
) -> ScenarioReport {
    let mut active: Vec<_> = spec
        .replicas
        .iter()
        .filter(|replica| Some(replica.failure_domain.as_str()) != failed)
        .collect();
    active.sort_by(|left, right| left.id.cmp(&right.id));
    let lost_replicas: Vec<_> = spec
        .replicas
        .iter()
        .filter(|replica| Some(replica.failure_domain.as_str()) == failed)
        .map(|replica| replica.id.clone())
        .collect();
    let mut memory: Vec<_> = active
        .iter()
        .map(|replica| MemoryState::new(replica.fixed_memory_gib))
        .collect();
    let mut intervals = Vec::with_capacity(trace.len());
    let mut served_requests = 0_u64;
    let mut unmet_requests = 0_u64;
    let mut served_prompt_tokens = 0_u64;
    let mut unmet_prompt_tokens = 0_u64;
    let mut served_output_tokens = 0_u64;
    let mut unmet_output_tokens = 0_u64;
    let mut saturated = BTreeSet::new();
    let mut spare_requests = f64::INFINITY;
    let mut spare_prefill = f64::INFINITY;
    let mut spare_decode = f64::INFINITY;

    for generated in trace {
        let interval = &generated.summary;
        let duration_seconds = f64::from(interval.duration_seconds);
        let interval_start = u64::from(interval.start_second) * 1_000_000;
        let interval_end = interval_start + u64::from(interval.duration_seconds) * 1_000_000;
        let mut loads: Vec<_> = (0..active.len()).map(|_| ReplicaLoad::default()).collect();
        let mut interval_reasons = BTreeSet::new();
        let mut unmet_interval_requests = 0_u32;
        let mut unmet_interval_prompt = 0_u64;
        let mut unmet_interval_output = 0_u64;
        for state in &mut memory {
            state.begin_interval(interval_start);
        }

        for (sequence, request) in generated.requests.iter().copied().enumerate() {
            for state in &mut memory {
                state.expire(request.arrival_micros);
            }
            if request.oversized {
                unmet_interval_requests += 1;
                unmet_interval_prompt += u64::from(request.prompt_tokens);
                unmet_interval_output += u64::from(request.output_tokens);
                if request.prompt_tokens > spec.constraints.max_prompt_tokens {
                    interval_reasons.insert("prompt token limit".to_string());
                }
                if request.output_tokens > spec.constraints.max_output_tokens {
                    interval_reasons.insert("output token limit".to_string());
                }
                continue;
            }
            if active.is_empty() {
                unmet_interval_requests += 1;
                unmet_interval_prompt += u64::from(request.prompt_tokens);
                unmet_interval_output += u64::from(request.output_tokens);
                interval_reasons.insert("no surviving replicas".to_string());
                continue;
            }

            let mut best: Option<Candidate> = None;
            let mut request_rejections = BTreeSet::new();
            for index in 0..active.len() {
                let (reasons, dominant_utilization, latency, memory_utilization, request_memory) =
                    candidate_rejections(
                        spec,
                        active[index],
                        &loads[index],
                        &memory[index],
                        request,
                        duration_seconds,
                    );
                if !reasons.is_empty() {
                    for reason in reasons {
                        *loads[index].rejection_counts.entry(reason).or_default() += 1;
                        request_rejections.insert(format!("{}: {reason}", active[index].id));
                    }
                    continue;
                }
                let candidate = Candidate {
                    index,
                    dominant_utilization,
                    latency_ms: latency,
                    memory_utilization,
                    request_memory_gib: request_memory,
                };
                let is_better = best.as_ref().is_none_or(|current| {
                    candidate
                        .dominant_utilization
                        .total_cmp(&current.dominant_utilization)
                        .then_with(|| candidate.latency_ms.total_cmp(&current.latency_ms))
                        .then_with(|| {
                            candidate
                                .memory_utilization
                                .total_cmp(&current.memory_utilization)
                        })
                        .then_with(|| active[candidate.index].id.cmp(&active[current.index].id))
                        .is_lt()
                });
                if is_better {
                    best = Some(candidate);
                }
            }

            let Some(candidate) = best else {
                unmet_interval_requests += 1;
                unmet_interval_prompt += u64::from(request.prompt_tokens);
                unmet_interval_output += u64::from(request.output_tokens);
                interval_reasons.extend(request_rejections);
                continue;
            };
            let load = &mut loads[candidate.index];
            let latency_micros = (candidate.latency_ms * 1_000.0).ceil();
            let end_micros = request
                .arrival_micros
                .saturating_add(latency_micros.min(u64::MAX as f64) as u64);
            load.requests += 1;
            load.prompt_tokens += u64::from(request.prompt_tokens);
            load.output_tokens += u64::from(request.output_tokens);
            load.estimated_latency_ms = load.estimated_latency_ms.max(candidate.latency_ms);
            memory[candidate.index].reserve(
                end_micros,
                (u64::from(interval.start_second) << 32) | sequence as u64,
                candidate.request_memory_gib,
            );
        }

        for state in &mut memory {
            state.expire(interval_end);
        }
        let mut replica_plans = Vec::with_capacity(active.len());
        let mut interval_served_requests = 0_u64;
        let mut interval_served_prompt = 0_u64;
        let mut interval_served_output = 0_u64;
        let mut interval_spare_requests = 0.0;
        let mut interval_spare_prefill = 0.0;
        let mut interval_spare_decode = 0.0;
        for (index, replica) in active.iter().enumerate() {
            let load = &loads[index];
            let request_rate = f64::from(load.requests) / duration_seconds;
            let prefill_rate = load.prompt_tokens as f64 / duration_seconds;
            let decode_rate = load.output_tokens as f64 / duration_seconds;
            let request_util = utilization(request_rate, replica.requests_per_second);
            let prefill_util = utilization(prefill_rate, replica.prefill_tokens_per_second);
            let decode_util = utilization(decode_rate, replica.decode_tokens_per_second);
            let memory_peak = memory[index].peak_gib;
            let memory_headroom = headroom(replica.memory_gib, memory_peak);
            let spare_request_rate = headroom(
                replica.requests_per_second * spec.constraints.max_utilization,
                request_rate,
            );
            let spare_prefill_rate = headroom(
                replica.prefill_tokens_per_second * spec.constraints.max_utilization,
                prefill_rate,
            );
            let spare_decode_rate = headroom(
                replica.decode_tokens_per_second * spec.constraints.max_utilization,
                decode_rate,
            );
            interval_spare_requests += spare_request_rate;
            interval_spare_prefill += spare_prefill_rate;
            interval_spare_decode += spare_decode_rate;
            if load.requests > 0
                && (request_util >= spec.constraints.max_utilization
                    || prefill_util >= spec.constraints.max_utilization
                    || decode_util >= spec.constraints.max_utilization)
            {
                saturated.insert(replica.id.clone());
            }
            let mut explanation: Vec<_> = load
                .rejection_counts
                .iter()
                .map(|(reason, count)| format!("{count} candidate request(s) rejected by {reason}"))
                .collect();
            if exceeds(memory_peak, replica.memory_gib) {
                explanation.push("fixed or live KV memory exceeds replica capacity".into());
            }
            interval_served_requests += u64::from(load.requests);
            interval_served_prompt += load.prompt_tokens;
            interval_served_output += load.output_tokens;
            replica_plans.push(ReplicaPlan {
                replica_id: replica.id.clone(),
                requests: load.requests,
                prompt_tokens: load.prompt_tokens,
                output_tokens: load.output_tokens,
                request_utilization: request_util,
                prefill_utilization: prefill_util,
                decode_utilization: decode_util,
                memory_gib: memory_peak,
                estimated_latency_ms: if load.requests == 0 {
                    replica.latency_ms
                } else {
                    load.estimated_latency_ms
                },
                spare_requests_per_second: spare_request_rate,
                spare_prefill_tokens_per_second: spare_prefill_rate,
                spare_decode_tokens_per_second: spare_decode_rate,
                memory_headroom_gib: memory_headroom,
                feasible: !exceeds(memory_peak, replica.memory_gib)
                    && !exceeds(request_util, spec.constraints.max_utilization)
                    && !exceeds(prefill_util, spec.constraints.max_utilization)
                    && !exceeds(decode_util, spec.constraints.max_utilization)
                    && !exceeds(load.estimated_latency_ms, spec.constraints.max_latency_ms),
                explanation,
            });
        }
        spare_requests = spare_requests.min(interval_spare_requests);
        spare_prefill = spare_prefill.min(interval_spare_prefill);
        spare_decode = spare_decode.min(interval_spare_decode);
        let interval_offered_requests = u64::from(interval.demand_requests);
        let interval_offered_prompt = interval.prompt_tokens;
        let interval_offered_output = interval.output_tokens;
        let interval_demand_conserved = interval_offered_requests
            == interval_served_requests + u64::from(unmet_interval_requests);
        let interval_tokens_conserved = interval_offered_prompt
            == interval_served_prompt + unmet_interval_prompt
            && interval_offered_output == interval_served_output + unmet_interval_output;
        served_requests += interval_served_requests;
        served_prompt_tokens += interval_served_prompt;
        served_output_tokens += interval_served_output;
        unmet_requests += u64::from(unmet_interval_requests);
        unmet_prompt_tokens += unmet_interval_prompt;
        unmet_output_tokens += unmet_interval_output;
        intervals.push(IntervalPlan {
            trace: interval.clone(),
            replicas: replica_plans,
            unmet_requests: unmet_interval_requests,
            unmet_prompt_tokens: unmet_interval_prompt,
            unmet_output_tokens: unmet_interval_output,
            demand_conserved: interval_demand_conserved,
            token_demand_conserved: interval_tokens_conserved,
            unmet_reasons: interval_reasons.into_iter().collect(),
        });
    }

    let offered_requests: u64 = trace
        .iter()
        .map(|interval| u64::from(interval.summary.demand_requests))
        .sum();
    let offered_prompt_tokens: u64 = trace.iter().map(|i| i.summary.prompt_tokens).sum();
    let offered_output_tokens: u64 = trace.iter().map(|i| i.summary.output_tokens).sum();
    let demand_conserved = offered_requests == served_requests + unmet_requests;
    let token_demand_conserved = offered_prompt_tokens
        == served_prompt_tokens + unmet_prompt_tokens
        && offered_output_tokens == served_output_tokens + unmet_output_tokens;
    ScenarioReport {
        failed_domain: failed.map(str::to_owned),
        lost_replicas,
        intervals,
        offered_requests,
        served_requests,
        unmet_requests,
        offered_prompt_tokens,
        served_prompt_tokens,
        unmet_prompt_tokens,
        offered_output_tokens,
        served_output_tokens,
        unmet_output_tokens,
        demand_conserved,
        token_demand_conserved,
        saturated_replicas: saturated.into_iter().collect(),
        spare_requests_per_second: spare_requests,
        spare_prefill_tokens_per_second: spare_prefill,
        spare_decode_tokens_per_second: spare_decode,
        feasible: unmet_requests == 0 && demand_conserved && token_demand_conserved,
    }
}
